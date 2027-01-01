// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The shape chosen where convex and concave edges meet is in the event:
//! replay makes the same shape at the same radii, and an event from before the
//! choice existed is still refused there.

mod support;

use geometry_engine::operations::blend_graph::{BlendRadius, EdgeFilletProfile};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use support::{along_x, boxed, edited, params_of, record, replayed, replayed_into, volume_of};
use timeline_engine::{rebuild_model_from_events, Operation, TimelineEvent};

/// The edges at the origin and whether each is convex (runs to positive
/// coordinates).
fn at_origin(m: &BRepModel) -> Vec<(EdgeId, bool)> {
    let at = |v: u32| m.vertices.get(v).unwrap().position;
    let mut out: Vec<(EdgeId, bool)> = m
        .edges
        .iter()
        .filter_map(|(id, e)| {
            let (a, b) = (at(e.start_vertex), at(e.end_vertex));
            let zero = |p: [f64; 3]| p.iter().all(|c| c.abs() < 1e-9);
            let far = match (zero(a), zero(b)) {
                (true, false) => b,
                (false, true) => a,
                _ => return None,
            };
            Some((id, far.iter().sum::<f64>() > 0.0))
        })
        .collect();
    out.sort_unstable();
    out
}

/// The body with the six-edge corner.
fn stepped(m: &mut BRepModel) -> SolidId {
    let mut s = boxed(m, [-4.0; 3], [4.0; 3]);
    for lo in [[0.0, 0.0, -4.0], [0.0, -4.0, 0.0], [-4.0, 0.0, 0.0]] {
        let b = boxed(m, lo, [4.0; 3]);
        s = boolean_operation(m, s, b, BooleanOp::Difference, BooleanOptions::default()).unwrap();
    }
    s
}

/// The six-edge corner filleted, `edge_by_edge` even where the radii are equal.
async fn recorded_as(
    shape: MixedCornerShape,
    convex: f64,
    concave: f64,
    edge_by_edge: bool,
) -> (Vec<TimelineEvent>, f64) {
    record("fillet_edges", |m| {
        let s = stepped(m);
        let edges = at_origin(m);
        assert_eq!(edges.len(), 6);
        let options = FilletOptions {
            fillet_type: if convex == concave && !edge_by_edge {
                FilletType::Constant(convex)
            } else {
                FilletType::PerEdgeConstant(
                    edges
                        .iter()
                        .map(|&(e, up)| (e, if up { convex } else { concave }))
                        .collect(),
                )
            },
            propagation: PropagationMode::None,
            mixed_corner: shape,
            ..FilletOptions::default()
        };
        fillet_edges(m, s, edges.iter().map(|e| e.0).collect(), options).unwrap();
        s
    })
    .await
}

async fn recorded(shape: MixedCornerShape, convex: f64, concave: f64) -> (Vec<TimelineEvent>, f64) {
    recorded_as(shape, convex, concave, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_makes_the_shape_that_was_chosen() {
    use MixedCornerShape::{Hollow, Raised};
    for (shape, convex, concave, by_hand) in [
        (Hollow, 1.0, 1.0, 255.6589837016549),
        (Raised, 1.0, 1.0, 256.3410162983451),
        (Hollow, 0.8, 1.2, 257.7026712363571),
        (Raised, 0.8, 1.2, 258.3769818686828),
    ] {
        let (events, made) = recorded(shape, convex, concave).await;
        assert!((made - by_hand).abs() < 1e-6, "{shape:?}: {made}");
        let mut m = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut m, &events);
        assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
        let v = volume_of(&mut m);
        assert!(
            (v - made).abs() < 1e-9,
            "{shape:?} {convex}/{concave}: replayed {v}, made {made}"
        );
    }
}

/// Take the key out, as in a document written before the choice existed: the
/// kernel of that day refused the corner, and the replay must not invent one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_event_without_the_choice_is_refused_as_it_was() {
    let (mut events, _) = recorded(MixedCornerShape::Hollow, 1.0, 1.0).await;
    let p = params_of(&mut events, "fillet_edges").unwrap();
    assert!(p.as_object_mut().unwrap().remove("mixed_corner").is_some());
    let mut m = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut m, &events);
    assert_eq!(outcome.events_skipped, 1, "only the fillet is refused");
    assert!((volume_of(&mut m) - 256.0).abs() < 1e-9);
}

/// Three radii at one corner of a block are one event: replay makes the same solid,
/// its edges by the same names, and without the choice it is refused as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn three_radii_at_a_corner_replay_as_they_were_made() {
    let names = |m: &BRepModel| {
        let mut out: Vec<u128> = m
            .edges
            .iter()
            .filter_map(|(id, _)| Some(m.edge_pid(id)?.as_u128()))
            .collect();
        out.sort_unstable();
        out
    };
    let kept = std::sync::Mutex::new(Vec::new());
    let (mut events, made) = record("fillet_edges", |m| {
        let s = boxed(m, [0.0; 3], [9.0, 8.0, 7.0]);
        let edges = at_origin(m);
        assert_eq!(edges.len(), 3);
        let radii = edges.iter().map(|e| e.0).zip([1.4, 0.7, 2.1]);
        let options = FilletOptions {
            fillet_type: FilletType::PerEdgeConstant(radii.collect()),
            propagation: PropagationMode::None,
            mixed_corner: MixedCornerShape::Hollow,
            ..FilletOptions::default()
        };
        fillet_edges(m, s, edges.iter().map(|e| e.0).collect(), options).unwrap();
        *kept.lock().unwrap() = names(m);
        s
    })
    .await;
    let mut m = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut m, &events);
    assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
    let v = volume_of(&mut m);
    assert!((v - made).abs() < 1e-9, "replayed {v}, made {made}");
    assert_eq!(names(&m), *kept.lock().unwrap());

    let p = params_of(&mut events, "fillet_edges").unwrap();
    assert!(p.as_object_mut().unwrap().remove("mixed_corner").is_some());
    let mut m = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut m, &events);
    assert_eq!(outcome.events_skipped, 1, "only the fillet is refused");
    assert!((volume_of(&mut m) - 504.0).abs() < 1e-9);
}

/// Editing the radius of a fillet given edge by edge, all at one radius, sets
/// every edge; it is never dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_one_radius_sets_every_edge() {
    use MixedCornerShape::{Hollow, Raised};
    for shape in [Hollow, Raised] {
        let (events, _) = recorded_as(shape, 1.0, 1.0, true).await;
        let (_, want) = recorded(shape, 0.8, 0.8).await;
        let got = replayed(&edited(&events, "fillet_edges", "radius", 0.8)).unwrap();
        assert!((got - want).abs() < 1e-9, "{got}, at 0.8 {want}");
    }
}

/// Where the radii differ there is no one radius to set: refused naming them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_the_radius_of_different_radii_is_refused() {
    let (events, _) = recorded(MixedCornerShape::Hollow, 0.8, 1.2).await;
    let why = replayed(&edited(&events, "fillet_edges", "radius", 1.0)).unwrap_err();
    assert!(why.contains("0.8") && why.contains("1.2"), "{why}");
}

type Kind = fn(&[EdgeId]) -> FilletType;

/// Every way of giving a radius that is not one number.
const VARYING: &[(&str, Kind)] = &[
    ("Variable", |_| FilletType::Variable(1.0, 3.0)),
    ("VariableStations", |_| {
        FilletType::VariableStations(vec![(0.0, 1.0), (0.4, 3.0), (1.0, 2.0)])
    }),
    ("PerEdgeProfile", |e| {
        let mut m: std::collections::HashMap<_, _> = e
            .iter()
            .map(|&e| (e, EdgeFilletProfile::Radius(BlendRadius::Constant(1.5))))
            .collect();
        m.insert(
            e[1],
            EdgeFilletProfile::Radius(BlendRadius::Linear {
                start: 1.0,
                end: 3.0,
            }),
        );
        FilletType::PerEdgeProfile(m)
    }),
];

async fn varying(kind: Kind) -> (Vec<TimelineEvent>, f64) {
    record("fillet_edges", |m| {
        let s = boxed(m, [0.0; 3], [20.0; 3]);
        let edges = along_x(m);
        assert_eq!(edges.len(), 4);
        let options = FilletOptions {
            fillet_type: kind(&edges),
            propagation: PropagationMode::None,
            ..FilletOptions::default()
        };
        fillet_edges(m, s, edges, options).unwrap();
        s
    })
    .await
}

/// A radius that changes along its edge is recorded edge by edge, and replay
/// makes the same fillets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changing_radius_replays_as_it_was_made() {
    for (name, kind) in VARYING {
        let (events, made) = varying(*kind).await;
        let got = replayed(&events).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!((got - made).abs() < 1e-9, "{name}: {got}, made {made}");
        let why = replayed(&edited(&events, "fillet_edges", "radius", 2.0)).unwrap_err();
        assert!(why.contains('1') && why.contains('3'), "{name}: {why}");
    }
}

/// The same fillets given in every other way an old event can hold.
const OLD: &[(&str, Kind)] = &[
    ("PerEdgeConstant, all equal", |e| {
        FilletType::PerEdgeConstant(e.iter().map(|&e| (e, 2.0)).collect())
    }),
    ("PerEdgeConstant, different", |e| {
        let radii = [1.0, 2.0, 3.0, 0.5];
        FilletType::PerEdgeConstant(e.iter().copied().zip(radii).collect())
    }),
    ("PerEdgeProfile, one of each", |e| {
        let one = [
            EdgeFilletProfile::Radius(BlendRadius::Constant(1.5)),
            EdgeFilletProfile::Radius(BlendRadius::Linear {
                start: 1.0,
                end: 3.0,
            }),
            EdgeFilletProfile::Radius(BlendRadius::Variable(vec![
                (0.0, 1.0),
                (0.4, 3.0),
                (1.0, 2.0),
            ])),
            EdgeFilletProfile::Chord(2.5),
        ];
        FilletType::PerEdgeProfile(e.iter().copied().zip(one).collect())
    }),
    ("Chord", |_| FilletType::Chord(2.5)),
];

/// The events as they were before the radii were recorded edge by edge.
fn without_radii(mut events: Vec<TimelineEvent>) -> Vec<TimelineEvent> {
    let p = params_of(&mut events, "fillet_edges").unwrap();
    p.as_object_mut().unwrap().remove("edge_radii");
    println!("{} radius {}", p["fillet_type"], p["radius"]);
    events
}

/// The text of an old event holds its radii: it rebuilds what was made, also
/// where the live edges have other ids than when it was recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_event_replays_from_its_text() {
    for (name, kind) in VARYING.iter().chain(OLD) {
        let (events, made) = varying(*kind).await;
        let events = without_radii(events);
        let got = replayed(&events).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!((got - made).abs() < 1e-9, "{name}: {got}, made {made}");
        let mut m = BRepModel::new();
        boxed(&mut m, [40.0; 3], [41.0; 3]);
        let got = replayed_into(&mut m, &events).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            (got - made).abs() < 1e-9,
            "{name}, moved ids: {got}, made {made}"
        );
    }
}

/// One radius on every edge of an old event can be edited, several cannot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_the_radius_of_an_old_event() {
    let (_, want) = varying(|_| FilletType::Constant(1.5)).await;
    for (name, kind) in VARYING.iter().chain(OLD) {
        let events = without_radii(varying(*kind).await.0);
        let got = replayed(&edited(&events, "fillet_edges", "radius", 1.5));
        if name.ends_with("all equal") {
            let got = got.unwrap();
            assert!((got - want).abs() < 1e-9, "{got}, at 1.5 {want}");
            continue;
        }
        let why = got.unwrap_err();
        let first = if *name == "Chord" { "2.5" } else { "1.0" };
        assert!(
            why.contains("no one radius") && why.contains(first),
            "{name}: {why}"
        );
    }
}

/// A text that is not what the kernel writes, or whose edges are not the
/// step's own, is refused naming it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_event_whose_text_was_changed_is_refused() {
    let events = without_radii(varying(OLD[1].1).await.0);
    let text = params_of(&mut events.clone(), "fillet_edges").unwrap()["fillet_type"]
        .as_str()
        .unwrap()
        .to_string();
    let entries: Vec<&str> = text
        .strip_prefix("PerEdgeConstant([")
        .and_then(|t| t.strip_suffix("])"))
        .unwrap()
        .split("), ")
        .collect();
    let (first, rest) = (format!("{})", entries[0]), entries[1..].join("), "));
    for bad in [
        text.replace("])", ""),
        text.replace("2.0", "two"),
        text.replace("2.0", "inf"),
        text.replace("PerEdgeConstant", "PerEdgeConstants"),
        format!("{text} "),
        format!("PerEdgeConstant([{first}, {first}, {rest}])"),
        format!("PerEdgeConstant([{rest}])"),
        format!("PerEdgeConstant([{first}, {rest}, (9999, 1.0)])"),
        "Constant(2.0".to_string(),
        "Function(\"<function>\")".to_string(),
    ] {
        let mut events = events.clone();
        params_of(&mut events, "fillet_edges").unwrap()["fillet_type"] = bad.clone().into();
        match replayed(&events) {
            Ok(v) => panic!("{bad}: built, volume {v}"),
            Err(why) => assert!(why.contains(bad.trim_end()), "{bad}: {why}"),
        }
    }
}

/// Three edges built and a text that has a radius for a fourth, too large for
/// it: accounted for where the step says that edge was skipped. A step older
/// than that list asked for all four and gets the same three.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_event_that_left_an_edge_sharp() {
    let mut all = Vec::new();
    let (events, made) = record("fillet_edges", |m| {
        let s = boxed(m, [0.0; 3], [20.0; 3]);
        all = along_x(m);
        let radii = [1.0, 2.0, 0.5];
        let options = FilletOptions {
            fillet_type: FilletType::PerEdgeConstant(all.iter().copied().zip(radii).collect()),
            propagation: PropagationMode::None,
            graceful_corner_skip: true,
            ..FilletOptions::default()
        };
        fillet_edges(m, s, all[..3].to_vec(), options).unwrap();
        s
    })
    .await;
    let mut events = without_radii(events);
    let p = params_of(&mut events, "fillet_edges").unwrap();
    let four = all.iter().copied().zip([1.0, 2.0, 0.5, 25.0]).collect();
    p["fillet_type"] = format!("{:?}", FilletType::PerEdgeConstant(four)).into();
    p["skipped_edges"] = serde_json::json!([{ "edge": all[3], "reason": { "kind": "not_built" } }]);
    let got = replayed(&events).unwrap();
    assert!((got - made).abs() < 1e-9, "{got}, made {made}");

    let p = params_of(&mut events, "fillet_edges").unwrap();
    let p = p.as_object_mut().unwrap();
    let skipped = p.remove("skipped_edges").unwrap();
    assert_eq!(skipped.as_array().unwrap().len(), 1);
    p.remove("edge_pids");
    p.insert("graceful_corner_skip".to_string(), false.into());
    // Three edges and four radii, and nothing that says why.
    let why = replayed(&events).unwrap_err();
    assert!(why.contains("PerEdgeConstant"), "{why}");
    for e in &mut events {
        if let Operation::Generic {
            command_type,
            parameters,
        } = &mut e.operation
        {
            if command_type == "fillet_edges" {
                let mut inputs = vec![parameters["inputs"][0].clone()];
                inputs.extend(all.iter().map(|e| format!("edge:{e}").into()));
                parameters["inputs"] = inputs.into();
            }
        }
    }
    let got = replayed(&events).unwrap();
    assert!(
        (got - made).abs() < 1e-9,
        "asked for all: {got}, made {made}"
    );
}

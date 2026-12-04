//! The drafting checks: where the primary datum is (`datum_a`), whether the
//! next datums take away the freedom it leaves (`datum_order`), and whether
//! every position on the part is located on the sheet
//! (`unlocated_stations`).
//!
//! The primary datum is the letter that comes first in the sheet's frames
//! most often (IS 10721 §6.2.3 ≡ ISO 5459: precedence is the frame order), and
//! "A" when no frame references a datum ([`primary_datum`]).
//!
//! `unlocated_stations` reads the station graph the sheet's certificate
//! read. When the certificate did not read one (`SheetInputs::stations` is
//! `None`) it makes no finding: it cannot say, so it says nothing, and the
//! certificate's own reading is what is missing.

use std::collections::BTreeMap;

use super::{Finding, SuggestedCall};
use crate::guidance::facts::{primary_datum, DecisionTopic, FaceFact, Facts, PartFacts};

/// cos 5°: two directions within 5° are parallel.
const COS_5: f64 = 0.996_194_698_091_745_5;

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn param(params: &serde_json::Value, name: &str, default: f64) -> f64 {
    params
        .get(name)
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(default)
}

/// A number as a drawing prints it: up to `places` decimals, no trailing
/// zeros.
fn num(v: f64, places: usize) -> String {
    let s = format!("{v:.places$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    };
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

fn finding(
    kind: &str,
    subject: String,
    values: &[(&str, String)],
    elements: Vec<String>,
    calls: Vec<SuggestedCall>,
) -> Finding {
    Finding {
        kind: kind.to_string(),
        subject,
        values: values
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        elements,
        calls,
        reasoned: None,
        source_override: None,
        criticality: None,
    }
}

fn call(tool: &str, args: serde_json::Value) -> SuggestedCall {
    SuggestedCall {
        tool: tool.to_string(),
        args,
    }
}

/// The face the datum `label` is on.
fn datum_face<'a>(part: &'a PartFacts, label: &str) -> Option<Option<&'a FaceFact>> {
    part.datums
        .iter()
        .find(|(l, _)| l == label)
        .map(|(_, key)| key.as_deref().and_then(|k| part.face(k)))
}

/// The face a decision's value names: `face_id` (the face id) or `face` (its
/// evidence key).
fn decided_face<'a>(part: &'a PartFacts, value: &serde_json::Value) -> Option<&'a FaceFact> {
    if let Some(id) = value.get("face_id").and_then(serde_json::Value::as_u64) {
        return part.faces.iter().find(|f| u64::from(f.id) == id);
    }
    value
        .get("face")
        .and_then(serde_json::Value::as_str)
        .and_then(|k| part.face(k))
}

/// The latest datum decision for `label` with a stated reason.
fn datum_decision<'a>(
    facts: &'a Facts,
    label: &str,
) -> Option<&'a crate::guidance::facts::Decision> {
    facts.evidence.decisions.iter().rev().find(|d| {
        d.topic == DecisionTopic::Datum
            && d.value.get("label").and_then(serde_json::Value::as_str) == Some(label)
            && !d.reason.trim().is_empty()
    })
}

/// The largest radius of a cylinder coaxial with the turned axis, and that
/// cylinder's face.
fn journal(part: &PartFacts) -> Option<(f64, u32)> {
    let (o, d) = part.turned_axis?;
    part.faces
        .iter()
        .filter(|f| f.kind == "cylinder")
        .filter_map(|f| {
            let (fo, fd) = f.axis?;
            let w = [fo[0] - o[0], fo[1] - o[1], fo[2] - o[2]];
            let s = dot(w, d);
            let off = [w[0] - s * d[0], w[1] - s * d[1], w[2] - s * d[2]];
            let coaxial = dot(fd, d).abs() >= 1.0 - 1e-9 && dot(off, off).sqrt() <= 1e-6;
            coaxial.then_some((f.radius?, f.id))
        })
        .fold(None, |best: Option<(f64, u32)>, (r, id)| match best {
            Some((br, _)) if br >= r => best,
            _ => Some((r, id)),
        })
}

/// `datum_a`: is the primary datum on the face the part seats on? The
/// finding kinds (plan "datum_a finding kinds"): `not_the_seat`,
/// `turned_on_a_plane`, `turned_which_seat`, `two_candidates`, `no_datum`;
/// any of them answered by a stated reason naming the datum's face becomes
/// `reasoned` (graded inform). Params: `margin`, `shaft_ld`, `flange_ld`.
pub fn datum_a(facts: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    let Some(part) = &facts.part else {
        return Vec::new();
    };
    let margin = param(params, "margin", 0.8);
    let shaft_ld = param(params, "shaft_ld", 2.0);
    let flange_ld = param(params, "flange_ld", 1.0);
    let p = primary_datum(&facts.sheet);
    let id = part.solid;

    let mut flats: Vec<&FaceFact> = part
        .faces
        .iter()
        .filter(|f| f.kind == "plane" && !f.blend)
        .collect();
    flats.sort_by(|a, b| {
        b.area
            .partial_cmp(&a.area)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.id.cmp(&b.id))
    });
    let largest = flats.first().copied();
    let max_area = largest.map_or(0.0, |f| f.area);
    let candidates: Vec<&FaceFact> = flats
        .iter()
        .copied()
        .filter(|f| f.area >= margin * max_area)
        .collect();
    let decision = datum_decision(facts, &p);
    let decide_call = call(
        "guidance_decide",
        serde_json::json!({ "part_id": id, "topic": "datum", "value": { "label": p } }),
    );

    let Some(on) = datum_face(part, &p) else {
        // No datum of that letter on this part.
        if facts.sheet.datum_refs.contains(&p) {
            let mut calls = Vec::new();
            if let Some(c) = largest {
                calls.push(call(
                    "gdt_datum",
                    serde_json::json!({ "part_id": id, "label": p, "face_id": c.id }),
                ));
            }
            return vec![finding(
                "no_datum",
                p.clone(),
                &[("p", p.clone())],
                Vec::new(),
                calls,
            )];
        }
        let any_datum_decision = facts
            .evidence
            .decisions
            .iter()
            .any(|d| d.topic == DecisionTopic::Datum);
        if part.datums.is_empty() && candidates.len() >= 2 && !any_datum_decision {
            let (c1, c2) = (candidates[0], candidates[1]);
            return vec![finding(
                "two_candidates",
                p.clone(),
                &[
                    ("c1", format!("face {}", c1.id)),
                    ("c2", format!("face {}", c2.id)),
                ],
                vec![c1.key(), c2.key()],
                vec![decide_call],
            )];
        }
        return Vec::new();
    };
    // The datum is dangling (its face is gone): the certificate says so.
    let Some(face) = on else {
        return Vec::new();
    };

    let mut out: Option<Finding> = None;
    let turned = part.turned_axis.zip(part.turned_ld);
    let mut prismatic_check = true;
    // A flange-shaped part judged as a prismatic one: its finding rests on
    // the flange standard too (IS 13099 §4.4, `flange_sources`).
    let mut flange = false;
    if let (Some(((_, axis), ld)), Some(n)) = (turned, face.normal) {
        prismatic_check = false;
        if ld >= shaft_ld {
            let (r, journal_face) = journal(part).unwrap_or((0.0, face.id));
            out = Some(finding(
                "turned_on_a_plane",
                p.clone(),
                &[("ld", num(ld, 1)), ("d", num(2.0 * r, 2)), ("p", p.clone())],
                vec![face.key()],
                vec![
                    call(
                        "gdt_datum_update",
                        serde_json::json!({ "part_id": id, "label": p, "face_id": journal_face }),
                    ),
                    decide_call.clone(),
                ],
            ));
        } else if ld <= flange_ld {
            // A flange, disc or cover seated on a face square to its axis is
            // the standard face-then-axis system: no finding. A face that is
            // not square to the axis is judged as a prismatic part's.
            prismatic_check = dot(n, axis).abs() < COS_5;
            flange = prismatic_check;
        } else if decision.is_none() {
            out = Some(finding(
                "turned_which_seat",
                p.clone(),
                &[("p", p.clone())],
                vec![face.key()],
                vec![decide_call.clone()],
            ));
        }
    }
    if prismatic_check && out.is_none() && face.normal.is_some() {
        if let Some(c) = largest {
            if c.id != face.id && face.area < margin * c.area {
                out = Some(finding(
                    "not_the_seat",
                    p.clone(),
                    &[
                        ("p", p.clone()),
                        ("f", face.id.to_string()),
                        ("area_f", num(face.area, 0)),
                        ("c", c.id.to_string()),
                        ("area_c", num(c.area, 0)),
                    ],
                    vec![face.key(), c.key()],
                    vec![
                        call(
                            "gdt_datum_update",
                            serde_json::json!({ "part_id": id, "label": p, "face_id": c.id }),
                        ),
                        decide_call.clone(),
                    ],
                ));
            }
        }
    }
    let Some(mut f) = out else {
        return Vec::new();
    };
    if flange {
        f.source_override = params
            .get("flange_sources")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok());
    }
    // A stated reason naming the face the datum is on answers it.
    if let Some(d) = decision {
        if decided_face(part, &d.value).is_some_and(|df| df.id == face.id) {
            f = finding(
                "reasoned",
                p.clone(),
                &[("p", p.clone()), ("f", face.id.to_string())],
                vec![face.key()],
                Vec::new(),
            );
            f.reasoned = Some(d.reason.trim().to_string());
        }
    }
    vec![f]
}

/// The direction a datum's face gives: a plane's normal or an axis.
enum Dir {
    Plane([f64; 3]),
    Axis,
}

fn dir_of(face: &FaceFact) -> Option<Dir> {
    if let Some(n) = face.normal {
        return Some(Dir::Plane(n));
    }
    face.axis.map(|_| Dir::Axis)
}

/// Does datum `later` take away nothing `earlier` left? Two planes within 5°
/// of parallel do; an axis square to a plane (|axis · normal| >= cos 5°), or
/// a plane square to an axis, does not.
fn parallel(earlier: &Dir, later: &Dir) -> bool {
    match (earlier, later) {
        (Dir::Plane(a), Dir::Plane(b)) => dot(*a, *b).abs() >= COS_5,
        _ => false,
    }
}

/// `datum_order`: the secondary and tertiary datums (the second and third
/// letters of the longest frame order) against the primary (and the
/// tertiary against both): `parallel` when a later plane is parallel to an
/// earlier one, `missing` when a frame names a letter the part has no datum
/// of, and `no_tertiary` when a position tolerance references a two-plane
/// system (a plane plus a square axis already fixes a position, IS 10721
/// §4.4; orientation tolerances need only one or two datums, §8).
pub fn datum_order(facts: &Facts, _params: &serde_json::Value) -> Vec<Finding> {
    let Some(part) = &facts.part else {
        return Vec::new();
    };
    let Some(order) =
        facts
            .sheet
            .frame_orders
            .iter()
            .fold(None, |best: Option<&Vec<String>>, o| match best {
                Some(b) if b.len() >= o.len() => Some(b),
                _ => Some(o),
            })
    else {
        return Vec::new();
    };
    if order.len() < 2 {
        return Vec::new();
    }
    let id = part.solid;
    let mut out = Vec::new();
    let mut dirs: Vec<(String, Dir)> = Vec::new();
    for (i, letter) in order.iter().enumerate() {
        let face = datum_face(part, letter).flatten();
        let Some(face) = face else {
            if datum_face(part, letter).is_none() {
                // Name a letter the part HAS: the nearest one before this,
                // else after it. A frame none of whose letters exist is the
                // primary rule's `no_datum`, not this one's.
                let has = |l: &&String| datum_face(part, l).is_some();
                let Some(before) = order[..i]
                    .iter()
                    .rev()
                    .find(has)
                    .or_else(|| order[i + 1..].iter().find(has))
                    .cloned()
                else {
                    continue;
                };
                out.push(finding(
                    "missing",
                    format!("missing:{letter}"),
                    &[("label", before), ("missing", letter.clone())],
                    Vec::new(),
                    vec![call(
                        "gdt_datum",
                        serde_json::json!({ "part_id": id, "label": letter }),
                    )],
                ));
            }
            continue;
        };
        let Some(d) = dir_of(face) else {
            continue;
        };
        if i > 0 {
            if let Some((other, _)) = dirs.iter().find(|(_, e)| parallel(e, &d)) {
                out.push(finding(
                    "parallel",
                    format!("parallel:{letter}"),
                    &[("label", letter.clone()), ("other", other.clone())],
                    vec![face.key()],
                    vec![
                        call(
                            "gdt_datum_update",
                            serde_json::json!({ "part_id": id, "label": letter }),
                        ),
                        call(
                            "guidance_decide",
                            serde_json::json!({ "part_id": id, "topic": "datum", "value": { "label": letter } }),
                        ),
                    ],
                ));
            }
        }
        dirs.push((letter.clone(), d));
    }
    if order.len() == 2 && facts.sheet.has_position_tolerance && out.is_empty() {
        let both_planes = dirs.len() == 2 && dirs.iter().all(|(_, d)| matches!(d, Dir::Plane(_)));
        if both_planes {
            out.push(finding(
                "no_tertiary",
                "no_tertiary".to_string(),
                &[
                    ("label", order[1].clone()),
                    (
                        "missing",
                        "a tertiary datum perpendicular to both".to_string(),
                    ),
                ],
                Vec::new(),
                vec![call(
                    "gdt_datum",
                    serde_json::json!({ "part_id": id, "label": "C" }),
                )],
            ));
        }
    }
    out
}

/// `unlocated_stations`: the station groups the sheet's statements leave
/// joined to nothing, and the dimensions that resolve to no station pair.
/// One finding per sheet: `n` (groups plus unresolved), `axes` ("X and Z"),
/// `first` (the first summary line naming a group). Nothing when the
/// certificate read no station graph.
pub fn unlocated_stations(facts: &Facts, _params: &serde_json::Value) -> Vec<Finding> {
    let Some(st) = &facts.sheet.stations else {
        return Vec::new();
    };
    let groups: usize = st.per_axis.iter().map(|a| a.missing.len()).sum();
    let n = groups + st.unresolved.len();
    if n == 0 {
        return Vec::new();
    }
    let axes: Vec<&str> = st
        .per_axis
        .iter()
        .filter(|a| !a.missing.is_empty())
        .map(|a| a.axis.as_str())
        .collect();
    let axes = match axes.as_slice() {
        [] => "the dimensioned axes".to_string(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let first = st
        .summary
        .iter()
        .find(|l| l.contains("located by nothing"))
        .cloned()
        .or_else(|| {
            st.unresolved
                .first()
                .map(|u| format!("{} ({}): {}", u.dimension, u.label, u.why))
        })
        .unwrap_or_default();
    let elements: Vec<String> = st
        .per_axis
        .iter()
        .flat_map(|a| a.missing.iter().flat_map(|m| m.faces.iter()))
        .map(|f| format!("face {f}"))
        .chain(st.unresolved.iter().map(|u| u.dimension.clone()))
        .collect();
    vec![finding(
        "default",
        "stations".to_string(),
        &[("n", n.to_string()), ("axes", axes), ("first", first)],
        elements,
        Vec::new(),
    )]
}

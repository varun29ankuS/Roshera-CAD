//! The reading checks: what of the part has not been looked at, what no
//! outside look reaches and has not been cut, and what has not been said
//! about it. They read [`PartFacts`] (precomputed: which faces each outside
//! look shows) and [`Evidence`] only, never the model.

use std::collections::{BTreeMap, BTreeSet};

use super::{Finding, SuggestedCall};
use crate::guidance::facts::{DecisionTopic, FaceFact, Facts, PartFacts};

/// Parameters the reading checks share.
struct Ignore {
    area_fraction: f64,
    blends: bool,
}

impl Ignore {
    fn of(params: &serde_json::Value) -> Self {
        Ignore {
            area_fraction: params
                .get("ignore_area_fraction")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.002),
            blends: params
                .get("ignore_blends")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
        }
    }

    /// The faces a reading rule judges: not a blend, not a sliver.
    fn judged<'a>(&self, part: &'a PartFacts) -> Vec<&'a FaceFact> {
        let total: f64 = part.faces.iter().map(|f| f.area).sum();
        part.faces
            .iter()
            .filter(|f| !(self.blends && f.blend))
            .filter(|f| f.area >= self.area_fraction * total)
            .collect()
    }
}

/// "2 cylinder, 1 plane": counts by kind, most first, then by name.
fn kinds(faces: &[&FaceFact]) -> String {
    let mut by: BTreeMap<&str, usize> = BTreeMap::new();
    for f in faces {
        *by.entry(f.kind.as_str()).or_insert(0) += 1;
    }
    let mut v: Vec<(&str, usize)> = by.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn round6(v: f64) -> f64 {
    let r = (v * 1e6).round() / 1e6;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn point_text(p: [f64; 3]) -> String {
    let t = |v: f64| {
        let s = format!("{:.1}", v);
        if s == "-0.0" {
            "0.0".to_string()
        } else {
            s
        }
    };
    format!("({}, {}, {})", t(p[0]), t(p[1]), t(p[2]))
}

/// `unseen_faces`: outside-visible faces no agent look has shown. One
/// finding per part, with the look that shows most of them (az / el name
/// where the camera stands, as `render_part` takes them).
pub fn unseen_faces(facts: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    let Some(part) = &facts.part else {
        return Vec::new();
    };
    let unseen: Vec<&FaceFact> = Ignore::of(params)
        .judged(part)
        .into_iter()
        .filter(|f| {
            let k = f.key();
            part.outside_visible.contains(&k) && !facts.evidence.seen.contains(&k)
        })
        .collect();
    if unseen.is_empty() {
        return Vec::new();
    }
    let keys: BTreeSet<String> = unseen.iter().map(|f| f.key()).collect();
    let mut best: Option<([f64; 3], usize)> = None;
    for (dir, shows) in &part.visible_from {
        let n = shows.iter().filter(|k| keys.contains(*k)).count();
        if n > 0 && best.is_none_or(|(_, m)| n > m) {
            best = Some((*dir, n));
        }
    }
    let (dir, k) = best.unwrap_or(([0.0, 0.0, -1.0], 0));
    let pos = [-dir[0], -dir[1], -dir[2]];
    let az = pos[1].atan2(pos[0]).to_degrees().round();
    let el = pos[2].clamp(-1.0, 1.0).asin().to_degrees().round();
    let (az, el) = (
        if az == 0.0 { 0.0 } else { az },
        if el == 0.0 { 0.0 } else { el },
    );
    vec![Finding {
        kind: "default".to_string(),
        subject: "unseen".to_string(),
        values: BTreeMap::from([
            ("n".to_string(), unseen.len().to_string()),
            ("kinds".to_string(), kinds(&unseen)),
            ("az".to_string(), format!("{az}")),
            ("el".to_string(), format!("{el}")),
            ("k".to_string(), k.to_string()),
        ]),
        elements: keys.into_iter().collect(),
        calls: vec![SuggestedCall {
            tool: "render_part".to_string(),
            args: serde_json::json!({
                "part_id": part.solid, "az": az, "el": el, "mode": "ids"
            }),
        }],
        reasoned: None,
        source_override: None,
        criticality: None,
    }]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n > 1e-12).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

/// Does the plane through `o` with normal `n` pass through `f`'s box (its
/// corners strictly on both sides)? The facts carry each face's box, not its
/// mesh: a box the plane crosses is how far the facts can say it cuts.
fn plane_crosses(f: &FaceFact, o: [f64; 3], n: [f64; 3]) -> bool {
    let (mut above, mut below) = (false, false);
    for i in 0..8 {
        let p = [
            f.bbox[i & 1][0],
            f.bbox[(i >> 1) & 1][1],
            f.bbox[(i >> 2) & 1][2],
        ];
        let d = (p[0] - o[0]) * n[0] + (p[1] - o[1]) * n[1] + (p[2] - o[2]) * n[2];
        above |= d > 1e-9;
        below |= d < -1e-9;
    }
    above && below
}

/// `internal_unseen`: faces no outside look reaches that no section has cut.
/// One finding per part, with a section through their area-weighted
/// centroid: on a turned part a plane containing the turned axis, else the
/// X, Y or Z plane that crosses most of them. `k` counts the faces whose box
/// the plane crosses.
pub fn internal_unseen(facts: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    let Some(part) = &facts.part else {
        return Vec::new();
    };
    let inside: Vec<&FaceFact> = Ignore::of(params)
        .judged(part)
        .into_iter()
        .filter(|f| {
            let k = f.key();
            !part.outside_visible.contains(&k) && !facts.evidence.cut.contains(&k)
        })
        .collect();
    if inside.is_empty() {
        return Vec::new();
    }
    let total: f64 = inside.iter().map(|f| f.area).sum();
    let mut c = [0.0; 3];
    for f in &inside {
        for k in 0..3 {
            c[k] += f.area * f.centroid[k];
        }
    }
    if total > 0.0 {
        c = [c[0] / total, c[1] / total, c[2] / total];
    }
    let count = |n: [f64; 3]| inside.iter().filter(|f| plane_crosses(f, c, n)).count();
    let normal = match part.turned_axis {
        Some((o, d)) => {
            // The plane through the centroid that contains the axis.
            let w = [c[0] - o[0], c[1] - o[1], c[2] - o[2]];
            let s = w[0] * d[0] + w[1] * d[1] + w[2] * d[2];
            let radial = [w[0] - s * d[0], w[1] - s * d[1], w[2] - s * d[2]];
            unit(cross(d, radial)).unwrap_or_else(|| {
                let e = if d[0].abs() < 0.9 {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, 1.0, 0.0]
                };
                unit(cross(d, e)).unwrap_or([1.0, 0.0, 0.0])
            })
        }
        None => {
            let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            let mut best = (axes[0], count(axes[0]));
            for a in &axes[1..] {
                let n = count(*a);
                if n > best.1 {
                    best = (*a, n);
                }
            }
            best.0
        }
    };
    let k = count(normal);
    let origin = [round6(c[0]), round6(c[1]), round6(c[2])];
    let normal = [round6(normal[0]), round6(normal[1]), round6(normal[2])];
    let keys: BTreeSet<String> = inside.iter().map(|f| f.key()).collect();
    vec![Finding {
        kind: "default".to_string(),
        subject: "inside".to_string(),
        values: BTreeMap::from([
            ("n".to_string(), inside.len().to_string()),
            ("kinds".to_string(), kinds(&inside)),
            ("origin".to_string(), point_text(origin)),
            ("normal".to_string(), point_text(normal)),
            ("k".to_string(), k.to_string()),
        ]),
        elements: keys.into_iter().collect(),
        calls: vec![SuggestedCall {
            tool: "section_view".to_string(),
            args: serde_json::json!({
                "part_id": part.solid, "p": origin, "normal": normal
            }),
        }],
        reasoned: None,
        source_override: None,
        criticality: None,
    }]
}

/// `reading_missing`: the topics among function, process and mating faces
/// with no recorded decision. No finding when all are said.
pub fn reading_missing(facts: &Facts, _params: &serde_json::Value) -> Vec<Finding> {
    let missing: Vec<DecisionTopic> = [
        DecisionTopic::Function,
        DecisionTopic::Process,
        DecisionTopic::MatingFaces,
    ]
    .into_iter()
    .filter(|t| facts.evidence.latest(*t).is_none())
    .collect();
    let Some(first) = missing.first() else {
        return Vec::new();
    };
    let topic = serde_json::to_value(first).unwrap_or(serde_json::Value::Null);
    let args = match &facts.part {
        Some(p) => serde_json::json!({ "part_id": p.solid, "topic": topic }),
        None => serde_json::json!({ "topic": topic }),
    };
    vec![Finding {
        kind: "default".to_string(),
        subject: "reading".to_string(),
        values: BTreeMap::from([(
            "missing".to_string(),
            missing
                .iter()
                .map(|t| t.words())
                .collect::<Vec<_>>()
                .join(", "),
        )]),
        elements: Vec::new(),
        calls: vec![SuggestedCall {
            tool: "guidance_decide".to_string(),
            args,
        }],
        reasoned: None,
        source_override: None,
        criticality: None,
    }]
}

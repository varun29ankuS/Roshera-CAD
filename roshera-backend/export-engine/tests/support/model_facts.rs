//! Everything a kernel model holds, as text, one line of facts per field:
//! what a file must give back. Written apart from the file format's own code,
//! from the kernel's `Debug` output, so a field the format forgets (or the
//! kernel gains) shows as a difference and is not forgotten here too. `Debug`
//! prints the shortest decimal that names an `f64` and no other, so equal text
//! is equal bits (a NaN's payload apart).

use geometry_engine::primitives::topology_builder::BRepModel;
use std::collections::BTreeMap;
use std::fmt::Debug;

/// Facts by where they are held: `"face 3 .tolerance"`.
pub type Facts = BTreeMap<String, String>;

/// One bracketed piece of pretty `Debug` text.
struct Node {
    open: String,
    inside: Vec<Node>,
    close: String,
}

fn parse(lines: &mut std::iter::Peekable<std::str::Lines<'_>>) -> Vec<Node> {
    let mut out = Vec::new();
    while let Some(line) = lines.peek().map(|l| l.trim()) {
        if line.starts_with(['}', ']', ')']) {
            break;
        }
        let open = line.to_string();
        lines.next();
        if open.ends_with(['{', '[', '(']) {
            let inside = parse(lines);
            let close = lines.next().unwrap_or_default().trim().to_string();
            out.push(Node {
                open,
                inside,
                close,
            });
        } else {
            out.push(Node {
                open,
                inside: Vec::new(),
                close: String::new(),
            });
        }
    }
    out
}

/// The text of a piece on one line, a map's entries in order of their text (a
/// hash map prints them in any).
fn text(n: &Node) -> String {
    if n.close.is_empty() {
        return n.open.clone();
    }
    let mut parts: Vec<String> = n.inside.iter().map(text).collect();
    // `key: {` or `{` alone: a map or a set. A struct has its name before.
    if n.open == "{" || n.open.ends_with(": {") {
        parts.sort();
    }
    format!("{}{}{}", n.open, parts.concat(), n.close)
}

/// What is worked out again from the rest whenever it is asked for.
const WORKED_OUT: [&str; 9] = [
    "cached_",
    "gate_checks",
    "verified_certificate",
    "display_mesh",
    "mutation_epoch",
    "collision_tree",
    "edge_connectivity",
    "face_adjacency",
    "cached_degree",
];

fn put(facts: &mut Facts, at: &str, thing: &dyn Debug) {
    let printed = format!("{thing:#?}");
    let nodes = parse(&mut printed.lines().peekable());
    let [whole] = nodes.as_slice() else {
        facts.insert(at.to_string(), printed);
        return;
    };
    // A struct with named fields is a fact a field; anything else is one.
    if !whole.open.ends_with(" {") || whole.open.ends_with(": {") {
        facts.insert(at.to_string(), text(whole));
        return;
    }
    facts.insert(at.to_string(), whole.open.clone());
    for field in &whole.inside {
        let name = field.open.split(':').next().unwrap_or_default();
        if !WORKED_OUT.iter().any(|w| name.starts_with(w)) {
            facts.insert(format!("{at} .{name}"), text(field));
        }
    }
}

/// Every fact of `model`. The fields are named one by one, none left to `..`:
/// one the kernel gains stops this from compiling until it is placed.
pub fn facts(model: &BRepModel) -> Facts {
    let BRepModel {
        vertices,
        curves,
        pcurves,
        edges,
        loops,
        surfaces,
        faces,
        shells,
        solids,
        sketch_planes,
        datums,
        datum_graph,
        // Worked out from the rest.
        location_cache: _,
        cap_apex_hint,
        // Of the running session, not of the part.
        recorder: _,
        tolerance,
        vertex_pids,
        edge_pids,
        face_pids,
        solid_pids,
        pid_to_vertex,
        pid_to_edge,
        pid_to_face,
        pid_to_solid,
        current_event_key: _,
        current_reserved_sequence: _,
        allocation_mark: _,
        allocation_divergences,
        allocation_space,
        root_counter,
        solid_provenance,
        solid_construction,
        solid_occurrence,
        solid_placement,
        missing_occurrences,
        document_unit,
        gdt,
        drf,
        labels,
    } = model;
    let mut f = Facts::new();
    for (id, v) in vertices.iter() {
        put(&mut f, &format!("vertex {id}"), &v);
    }
    for (id, c) in curves.iter() {
        put(&mut f, &format!("curve {id}"), &c);
    }
    for (id, p) in pcurves.iter() {
        put(&mut f, &format!("pcurve {id}"), p);
    }
    for (id, e) in edges.iter() {
        put(&mut f, &format!("edge {id}"), e);
    }
    for (id, l) in loops.iter() {
        put(&mut f, &format!("loop {id}"), l);
    }
    for (id, s) in surfaces.iter() {
        put(&mut f, &format!("surface {id}"), &s);
    }
    for (id, x) in faces.iter() {
        put(&mut f, &format!("face {id}"), x);
    }
    for (id, s) in shells.iter() {
        put(&mut f, &format!("shell {id}"), s);
    }
    for (id, s) in solids.iter() {
        put(&mut f, &format!("solid {id}"), s);
    }
    let rest: [(&str, &dyn Debug); 24] = [
        ("next ids", &model.allocation_cursor()),
        ("sketch planes", sketch_planes),
        ("datums", datums),
        ("datum graph", datum_graph),
        ("inside points of faces", cap_apex_hint),
        ("tolerance", tolerance),
        ("vertex names", vertex_pids),
        ("edge names", edge_pids),
        ("face names", face_pids),
        ("solid names", solid_pids),
        ("vertices by name", pid_to_vertex),
        ("edges by name", pid_to_edge),
        ("faces by name", pid_to_face),
        ("solids by name", pid_to_solid),
        ("id divergences", allocation_divergences),
        ("id space", allocation_space),
        ("root counter", root_counter),
        ("solid provenance", solid_provenance),
        ("solid sketches", solid_construction),
        ("solid uses", solid_occurrence),
        ("solid placement", solid_placement),
        ("missing parts", missing_occurrences),
        ("unit", document_unit),
        ("gdt", gdt),
    ];
    for (at, thing) in rest {
        put(&mut f, at, thing);
    }
    put(&mut f, "drf", drf);
    put(&mut f, "labels", labels);
    f
}

/// Where the two differ: the place, what it was, what it is.
pub fn differences(was: &Facts, is: &Facts) -> Vec<(String, String, String)> {
    let none = || "(gone)".to_string();
    let mut out: Vec<_> = was
        .iter()
        .filter(|(k, v)| is.get(*k) != Some(v))
        .map(|(k, v)| {
            (
                k.clone(),
                v.clone(),
                is.get(k).cloned().unwrap_or_else(none),
            )
        })
        .collect();
    out.extend(
        is.iter()
            .filter(|(k, _)| !was.contains_key(*k))
            .map(|(k, v)| (k.clone(), "(none)".to_string(), v.clone())),
    );
    out
}

//! Section bench: cut one STEP part on many planes and write what each cut
//! gave, to be compared with an independent kernel
//! (`roshera-eval/drawing-bench/section_check.py` cuts the same file on the
//! same planes with FreeCAD and compares the areas).
//!
//! usage: section_probe <file.step> <out.json> [framed] [ox,oy,oz,nx,ny,nz ...]
//!
//! Without planes it cuts, along each axis: five stations of the part's box
//! (its exact middle included), and the planes through the axes of its
//! cylinders (the planes a drawing sections on); and one oblique plane.
//! `framed` first turns the part as the drawing does.

use std::collections::BTreeSet;
use std::time::Instant;

use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::section::section_solid_by_plane;
use geometry_engine::primitives::surface::Cylinder;
use serde_json::json;

/// Cylinder axis planes cut per direction.
const AXIS_PLANES: usize = 4;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(path), Some(out)) = (args.first(), args.get(1)) else {
        eprintln!("usage: section_probe <file.step> <out.json> [framed] [plane ...]");
        std::process::exit(2);
    };
    let text = String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned();
    let (mut model, _) = match ExportEngine::new().import_step_content_uncertified(&text, "probe") {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("import failed: {e}");
            std::process::exit(1);
        }
    };
    let solid = model
        .solids
        .iter()
        .map(|(id, s)| {
            let faces: usize = s
                .all_shells()
                .iter()
                .filter_map(|sh| model.shells.get(*sh))
                .map(|sh| sh.faces.len())
                .sum();
            (faces, id)
        })
        .max_by_key(|(faces, id)| (*faces, std::cmp::Reverse(*id)));
    let Some((faces, solid)) = solid else {
        eprintln!("the file imported no solid");
        std::process::exit(1);
    };
    if args.iter().any(|a| a == "framed") {
        geometry_engine::drawing::frame_for_drawing(&mut model, solid);
    }
    let mut planes: Vec<([f64; 3], [f64; 3])> = args[2..]
        .iter()
        .filter_map(|a| {
            let v: Vec<f64> = a.split(',').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 6).then(|| ([v[0], v[1], v[2]], [v[3], v[4], v[5]]))
        })
        .collect();
    // Planes asked for by hand are looked at closely: their caps' outlines too.
    let outlines = !planes.is_empty();
    if planes.is_empty() {
        planes = default_planes(&model, solid);
    }
    let mut cuts = Vec::new();
    for (o, n) in planes {
        let t = Instant::now();
        let made = section_solid_by_plane(
            &model,
            solid,
            Point3::new(o[0], o[1], o[2]),
            Vector3::new(n[0], n[1], n[2]),
            Tolerance::default(),
        );
        let ms = t.elapsed().as_secs_f64() * 1e3;
        cuts.push(match made {
            Ok(caps) => {
                let area: f64 = caps
                    .iter()
                    .flat_map(|c| {
                        c.indices.iter().map(|t| {
                            let [a, b, d] = t.map(|i| c.vertices[i as usize]);
                            (b - a).cross(&(d - a)).magnitude() * 0.5
                        })
                    })
                    .sum();
                let mut cut =
                    json!({"o": o, "n": n, "ok": true, "caps": caps.len(), "area": area, "ms": ms});
                if outlines {
                    cut["points"] = caps
                        .iter()
                        .flat_map(|c| c.vertices.iter().map(|p| [p.x, p.y, p.z]))
                        .collect();
                }
                cut
            }
            Err(e) => json!({"o": o, "n": n, "ok": false, "error": e.to_string(), "ms": ms}),
        });
    }
    let ok = cuts.iter().filter(|c| c["ok"] == json!(true)).count();
    println!("{path}: {faces} faces, {ok} of {} cuts made", cuts.len());
    let doc = json!({"step": path, "faces": faces, "cuts": cuts});
    if let Err(e) = std::fs::write(out, doc.to_string()) {
        eprintln!("could not write {out}: {e}");
        std::process::exit(1);
    }
}

fn default_planes(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid: u32,
) -> Vec<([f64; 3], [f64; 3])> {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut axes: [BTreeSet<i64>; 3] = Default::default();
    let shells = model
        .solids
        .get(solid)
        .map(|s| s.all_shells())
        .unwrap_or_default();
    for face in shells
        .iter()
        .filter_map(|sh| model.shells.get(*sh))
        .flat_map(|sh| sh.faces.iter())
        .filter_map(|f| model.faces.get(*f))
    {
        for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let Some(lp) = model.loops.get(lid) else {
                continue;
            };
            for e in lp.edges.iter().filter_map(|e| model.edges.get(*e)) {
                for s in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    if let Ok(p) = e.evaluate(s, &model.curves) {
                        for (k, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                            lo[k] = lo[k].min(x);
                            hi[k] = hi[k].max(x);
                        }
                    }
                }
            }
        }
        let cyl = model
            .surfaces
            .get(face.surface_id)
            .and_then(|s| s.as_any().downcast_ref::<Cylinder>().cloned());
        if let Some(c) = cyl {
            let (o, a) = (
                [c.origin.x, c.origin.y, c.origin.z],
                [c.axis.x, c.axis.y, c.axis.z],
            );
            for k in 0..3 {
                if a[k].abs() < 1e-9 {
                    axes[k].insert((o[k] * 1e6).round() as i64);
                }
            }
        }
    }
    let mid = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    let mut planes = Vec::new();
    for k in 0..3 {
        let mut n = [0.0; 3];
        n[k] = 1.0;
        let mut at = |x: f64| {
            let mut o = mid;
            o[k] = x;
            planes.push((o, n));
        };
        for f in [0.13, 0.31, 0.5, 0.69, 0.87] {
            at(lo[k] + f * (hi[k] - lo[k]));
        }
        let all: Vec<i64> = axes[k].iter().copied().collect();
        let step = all.len().div_ceil(AXIS_PLANES).max(1);
        for q in all.iter().step_by(step) {
            at(*q as f64 * 1e-6);
        }
    }
    planes.push((mid, [0.36, 0.48, 0.8]));
    planes
}

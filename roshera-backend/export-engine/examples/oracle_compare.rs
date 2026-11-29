//! DEV TOOL (not product code): hold our reading of a STEP part against
//! OpenCASCADE's, face by face, and print only where the two disagree.
//!
//! `roshera-eval/cadgenbench-oracle/occt_faces.py`, run in FreeCAD, writes
//! OCCT's reading of every face of the part. This imports the same file with
//! our importer, pairs each OCCT face with one of ours, and reports:
//!
//! - **off our surface**: points OCCT places on the trimmed face lie off the
//!   surface WE built for it. When the dense check agrees, we read the surface
//!   wrong. When the dense check finds the points on it, only our projection
//!   (`closest_point`) is wrong.
//! - **edges off**: our edges lie farther from our surface than OCCT's lie
//!   from its own. Either an edge or the surface was read wrong.
//! - **unpaired**: faces that only one side has.
//!
//! Faces are paired by the box round their EDGES, the same box on both sides.
//! The nearest box decides. Surface fit only breaks a near tie (boxes within
//! `TIE` of the nearest, such as the two sides of a very thin wall), because
//! the fit leans on our projection, which may itself be what is wrong.
//! An unpaired face is listed with the nearest box on the other side and how
//! far off it is: a box that far off usually means one side reads an edge of
//! that face differently.
//!
//! usage: oracle_compare <file.step> <occt.json> [gap_mm]
//!   gap_mm (default 0.01): a disagreement smaller than this is not reported.

use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Tolerance};
use geometry_engine::primitives::surface::{GeneralNurbsSurface, Surface};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::tessellation::edge_cache::EdgeSampleCache;
use geometry_engine::tessellation::TessellationParams;
use serde_json::Value;

/// How many of the nearest boxes compete on surface fit.
const CANDIDATES: usize = 3;
/// Boxes this much farther than the nearest (mm) still compete on fit.
const TIE: f64 = 0.01;
/// The dense check: grid points per parameter direction.
const DENSE: usize = 160;

struct Ours {
    id: u32,
    kind: &'static str,
    lo: [f64; 3],
    hi: [f64; 3],
    edge_off: f64,
}

struct Theirs {
    index: u64,
    kind: String,
    lo: [f64; 3],
    hi: [f64; 3],
    edge_off: f64,
    edge_tol: f64,
    samples: Vec<Point3>,
    surface: Value,
}

fn triple(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([
        a.first()?.as_f64()?,
        a.get(1)?.as_f64()?,
        a.get(2)?.as_f64()?,
    ])
}

fn theirs(json: &Value) -> Vec<Theirs> {
    let Some(faces) = json.get("faces").and_then(Value::as_array) else {
        return Vec::new();
    };
    faces
        .iter()
        .filter_map(|f| {
            let bx = f.get("edge_box")?.as_array()?;
            Some(Theirs {
                index: f.get("index")?.as_u64()?,
                kind: f
                    .pointer("/surface/kind")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                lo: triple(bx.first()?)?,
                hi: triple(bx.get(1)?)?,
                edge_off: f.get("edge_to_own_surface")?.as_f64()?,
                edge_tol: f
                    .get("edge_tolerance")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                samples: f
                    .get("samples")?
                    .as_array()?
                    .iter()
                    .filter_map(|p| triple(p).map(|[x, y, z]| Point3::new(x, y, z)))
                    .collect(),
                surface: f.get("surface").cloned().unwrap_or(Value::Null),
            })
        })
        .collect()
}

/// Distance from `p` to the surface point our projection lands on.
fn off(surface: &dyn Surface, p: &Point3, tol: Tolerance) -> f64 {
    surface
        .closest_point(p, tol)
        .and_then(|(u, v)| surface.point_at(u, v))
        .map_or(f64::INFINITY, |q| q.distance(p))
}

/// Distance from `p` to the nearest point of a dense grid over the surface's
/// parameter domain, refined by our projection from there. `None` when the
/// domain is unbounded (planes, cylinders): nothing to grid.
fn dense_off(surface: &dyn Surface, p: &Point3, tol: Tolerance) -> Option<f64> {
    let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
    if ![u0, u1, v0, v1].iter().all(|x| x.is_finite()) || u1 <= u0 || v1 <= v0 {
        return None;
    }
    let mut best = (f64::INFINITY, (u0, v0));
    for i in 0..=DENSE {
        let u = u0 + (u1 - u0) * i as f64 / DENSE as f64;
        for j in 0..=DENSE {
            let v = v0 + (v1 - v0) * j as f64 / DENSE as f64;
            if let Ok(q) = surface.point_at(u, v) {
                let d = q.distance(p);
                if d < best.0 {
                    best = (d, (u, v));
                }
            }
        }
    }
    let refined = surface
        .closest_point_near(p, best.1, tol)
        .and_then(|(u, v)| surface.point_at(u, v))
        .map_or(f64::INFINITY, |q| q.distance(p));
    Some(best.0.min(refined))
}

fn ours(model: &BRepModel, tol: Tolerance) -> Vec<Ours> {
    let params = TessellationParams::default();
    let cache = EdgeSampleCache::new(&params);
    let mut out = Vec::new();
    for (_, solid) in model.solids.iter() {
        for sh in solid.all_shells() {
            let Some(shell) = model.shells.get(sh) else {
                continue;
            };
            for &fid in &shell.faces {
                let Some(face) = model.faces.get(fid) else {
                    continue;
                };
                let Some(surface) = model.surfaces.get(face.surface_id) else {
                    continue;
                };
                let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
                let mut edge_off = 0.0_f64;
                let mut loops = vec![face.outer_loop];
                loops.extend(face.inner_loops.iter().copied());
                for l in loops {
                    let Some(lp) = model.loops.get(l) else {
                        continue;
                    };
                    for &e in &lp.edges {
                        for p in cache.get_or_compute(e, model).iter() {
                            for (k, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                                lo[k] = lo[k].min(c);
                                hi[k] = hi[k].max(c);
                            }
                            edge_off = edge_off.max(off(surface, p, tol));
                        }
                    }
                }
                out.push(Ours {
                    id: fid,
                    kind: surface.type_name(),
                    lo,
                    hi,
                    edge_off,
                });
            }
        }
    }
    out
}

fn box_gap(a: (&[f64; 3], &[f64; 3]), b: (&[f64; 3], &[f64; 3])) -> f64 {
    (0..3)
        .map(|k| (a.0[k] - b.0[k]).abs().max((a.1[k] - b.1[k]).abs()))
        .fold(0.0, f64::max)
}

fn median(mut xs: Vec<f64>) -> f64 {
    if xs.is_empty() {
        return f64::INFINITY;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs[xs.len() / 2]
}

/// A B-spline surface's definition, read the same way on both sides.
struct Definition {
    degree: [u64; 2],
    poles: [u64; 2],
    rational: bool,
    u_knots: Vec<(f64, u64)>,
    v_knots: Vec<(f64, u64)>,
}

/// Distinct knot values with their multiplicities.
fn distinct(knots: &[f64]) -> Vec<(f64, u64)> {
    let mut out: Vec<(f64, u64)> = Vec::new();
    for &x in knots {
        match out.last_mut() {
            Some((v, m)) if (x - *v).abs() <= 1e-12 => *m += 1,
            _ => out.push((x, 1)),
        }
    }
    out
}

fn our_definition(surface: &dyn Surface) -> Option<Definition> {
    let n = &surface
        .as_any()
        .downcast_ref::<GeneralNurbsSurface>()?
        .nurbs;
    Some(Definition {
        degree: [n.degree_u as u64, n.degree_v as u64],
        poles: [
            n.control_points.len() as u64,
            n.control_points.first().map_or(0, Vec::len) as u64,
        ],
        rational: n.weights.iter().flatten().any(|w| (w - 1.0).abs() > 1e-12),
        u_knots: distinct(n.knots_u.values()),
        v_knots: distinct(n.knots_v.values()),
    })
}

fn occt_definition(s: &Value) -> Option<Definition> {
    let pair = |k: &str| -> Option<[u64; 2]> {
        let a = s.get(k)?.as_array()?;
        Some([a.first()?.as_u64()?, a.get(1)?.as_u64()?])
    };
    let knots = |k: &str, m: &str| -> Option<Vec<(f64, u64)>> {
        let ks = s.get(k)?.as_array()?;
        let ms = s.get(m)?.as_array()?;
        ks.iter()
            .zip(ms)
            .map(|(k, m)| Some((k.as_f64()?, m.as_u64()?)))
            .collect()
    };
    let rational = s
        .get("rational")?
        .as_array()?
        .iter()
        .any(|r| r.as_bool() == Some(true));
    Some(Definition {
        degree: pair("degree")?,
        poles: pair("poles")?,
        rational,
        u_knots: knots("u_knots", "u_mults")?,
        v_knots: knots("v_knots", "v_mults")?,
    })
}

/// A knot vector short enough to read: all of it when it has at most eight
/// distinct values, else its first four and last two.
fn short(k: &[(f64, u64)]) -> String {
    let show = |s: &[(f64, u64)]| {
        s.iter()
            .map(|(v, m)| format!("{v:.6}x{m}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    if k.len() <= 8 {
        show(k)
    } else {
        format!(
            "{} ... {} ({} distinct)",
            show(&k[..4]),
            show(&k[k.len() - 2..]),
            k.len()
        )
    }
}

/// One line when our definition is OCCT's; otherwise each field that differs.
fn compare_definitions(occt: &Definition, ours: &Definition) -> String {
    let same_knots = |a: &[(f64, u64)], b: &[(f64, u64)]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| (x.0 - y.0).abs() <= 1e-9 && x.1 == y.1)
    };
    let mut diffs = Vec::new();
    if occt.degree != ours.degree {
        diffs.push(format!(
            "degree occt {:?} ours {:?}",
            occt.degree, ours.degree
        ));
    }
    if occt.poles != ours.poles {
        diffs.push(format!("poles occt {:?} ours {:?}", occt.poles, ours.poles));
    }
    if occt.rational != ours.rational {
        diffs.push(format!(
            "rational occt {} ours {}",
            occt.rational, ours.rational
        ));
    }
    if !same_knots(&occt.u_knots, &ours.u_knots) {
        diffs.push(format!(
            "u knots occt {} | ours {}",
            short(&occt.u_knots),
            short(&ours.u_knots)
        ));
    }
    if !same_knots(&occt.v_knots, &ours.v_knots) {
        diffs.push(format!(
            "v knots occt {} | ours {}",
            short(&occt.v_knots),
            short(&ours.v_knots)
        ));
    }
    if diffs.is_empty() {
        format!(
            "definition: same as OCCT (degree {:?}, poles {:?}, rational {}, u knots {}, v knots {})",
            ours.degree,
            ours.poles,
            ours.rational,
            short(&ours.u_knots),
            short(&ours.v_knots)
        )
    } else {
        format!("definition DIFFERS: {}", diffs.join("; "))
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(step), Some(oracle)) = (args.next(), args.next()) else {
        println!("usage: oracle_compare <file.step> <occt.json> [gap_mm]");
        return;
    };
    let gap: f64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0.01);
    let Ok(text) = std::fs::read(&step) else {
        println!("cannot read {step}");
        return;
    };
    let Ok(json) = std::fs::read_to_string(&oracle)
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()))
    else {
        println!("cannot read {oracle} as JSON");
        return;
    };
    let text = String::from_utf8_lossy(&text).into_owned();
    let Ok((model, _)) = ExportEngine::new().import_step_content_uncertified(&text, "oracle")
    else {
        println!("our import failed");
        return;
    };
    let tol = Tolerance::default();
    let occt = theirs(&json);
    let ours = ours(&model, tol);
    println!(
        "faces: occt {} ours {} | occt valid {} volume {}",
        occt.len(),
        ours.len(),
        json.get("valid").unwrap_or(&Value::Null),
        json.get("volume").unwrap_or(&Value::Null)
    );

    let mut paired = vec![0usize; ours.len()];
    let mut unpaired_occt = Vec::new();
    let mut findings: Vec<(f64, String)> = Vec::new();
    for t in &occt {
        let size = (0..3)
            .map(|k| (t.hi[k] - t.lo[k]).powi(2))
            .sum::<f64>()
            .sqrt();
        let reach = 0.05 + 0.02 * size;
        let mut near: Vec<(f64, usize)> = ours
            .iter()
            .enumerate()
            .map(|(i, o)| (box_gap((&t.lo, &t.hi), (&o.lo, &o.hi)), i))
            .collect();
        near.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let nearest = near.first().copied();
        near.retain(|(g, _)| *g <= reach);
        near.truncate(CANDIDATES);
        if let Some(&(first, _)) = near.first() {
            near.retain(|(g, _)| *g <= first + TIE);
        }
        let fit = |i: usize| -> Option<(f64, Vec<f64>)> {
            let o = &ours[i];
            let face = model.faces.get(o.id)?;
            let surface = model.surfaces.get(face.surface_id)?;
            let d: Vec<f64> = t.samples.iter().map(|p| off(surface, p, tol)).collect();
            Some((median(d.clone()), d))
        };
        let best = near
            .iter()
            .filter_map(|&(g, i)| fit(i).map(|(m, d)| (m, g, i, d)))
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, box_off, i, d)) = best else {
            unpaired_occt.push((t, nearest.map(|(g, i)| (g, ours[i].id, ours[i].kind))));
            continue;
        };
        paired[i] += 1;
        let o = &ours[i];
        let worst = d.iter().copied().fold(0.0, f64::max);
        let edges_worse = o.edge_off - t.edge_off.max(t.edge_tol);
        // OCCT's points include its face's boundary, which lies up to
        // `edge_off` from OCCT's own surface: a point that far off ours is
        // not a disagreement.
        let allow = gap + t.edge_off;
        if worst <= allow && edges_worse <= gap {
            continue;
        }
        let Some(surface) = model
            .faces
            .get(o.id)
            .and_then(|f| model.surfaces.get(f.surface_id))
        else {
            continue;
        };
        let dense = if worst > allow {
            t.samples
                .iter()
                .zip(&d)
                .filter(|(_, &x)| x > allow)
                .take(6)
                .filter_map(|(p, _)| dense_off(surface, p, tol))
                .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))
        } else {
            None
        };
        let verdict = match dense {
            Some(x) if worst > allow && x <= allow => {
                "OUR PROJECTION misses: the dense check finds OCCT's points on our surface"
            }
            Some(_) => "OUR SURFACE is not OCCT's: the dense check confirms the points lie off it",
            None if worst > allow => "off our surface (no dense check: unbounded domain)",
            None => "our edges lie off our surface farther than OCCT's",
        };
        let mut line = format!(
            "occt face {} ({}) ~ our face {} ({}), boxes {:.3} apart\n  {verdict}\n  occt points off our surface: worst {:.4} median {:.4}{}\n  edges off own surface: ours {:.4}, occt {:.4} (tolerance {:.4})",
            t.index,
            t.kind,
            o.id,
            o.kind,
            box_off,
            worst,
            median(d.clone()),
            dense.map_or(String::new(), |x| format!(", dense {x:.4}")),
            o.edge_off,
            t.edge_off,
            t.edge_tol,
        );
        if let (Some(a), Some(b)) = (occt_definition(&t.surface), our_definition(surface)) {
            line.push_str(&format!("\n  {}", compare_definitions(&a, &b)));
        }
        findings.push((worst.max(edges_worse), line));
    }
    findings.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let unpaired_ours: Vec<&Ours> = ours
        .iter()
        .zip(&paired)
        .filter(|(_, &n)| n == 0)
        .map(|(o, _)| o)
        .collect();
    let shared: Vec<(&Ours, usize)> = ours
        .iter()
        .zip(paired.iter().copied())
        .filter(|(_, n)| *n > 1)
        .collect();
    println!(
        "disagreements {} (gap {gap}) | unpaired: occt {} ours {} | our faces paired twice or more {}",
        findings.len(),
        unpaired_occt.len(),
        unpaired_ours.len(),
        shared.len()
    );
    for (_, line) in &findings {
        println!("{line}");
    }
    for (t, nearest) in &unpaired_occt {
        println!(
            "unpaired occt face {} ({}) box {:?}..{:?}",
            t.index, t.kind, t.lo, t.hi
        );
        if let Some((g, id, kind)) = nearest {
            let o = ours.iter().find(|o| o.id == *id);
            println!(
                "  nearest of ours: face {id} ({kind}), boxes {g:.3} apart{}",
                o.map_or(String::new(), |o| format!(
                    ", its box {:?}..{:?}",
                    o.lo, o.hi
                ))
            );
        }
    }
    for o in &unpaired_ours {
        println!(
            "unpaired our face {} ({}) box {:?}..{:?} edges off surface {:.4}",
            o.id, o.kind, o.lo, o.hi, o.edge_off
        );
    }
    for (o, n) in &shared {
        println!("our face {} ({}) paired with {n} occt faces", o.id, o.kind);
    }
}

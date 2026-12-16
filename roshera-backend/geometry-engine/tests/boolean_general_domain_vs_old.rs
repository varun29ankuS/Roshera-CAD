// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Head to head (phase P3b, the owner's rule: compare new with old on quality
//! AND speed): point-in-face classification by the general boolean's face
//! domain against the old routines, on the same kernel-built faces (real
//! primitives and the old boolean's own results, placed by `transform_solid`)
//! and the same points:
//! - `operations::boolean::membership::is_point_in_face`, the one the old
//!   boolean classifies with (through `old_point_in_face_for_comparison`),
//!   at the old boolean's own tolerance;
//! - `Face::contains_point`, at the kernel surface's own parameters of the
//!   point (`Surface::closest_point`);
//! - `queries::lmd::footpoint_in_face`.
//!
//! Points, each scored against the face's oracle (`domain_cases`):
//! - `random`: points of the surface at least 0.05 mm from every edge;
//! - `mid`: 1e-3 mm either side of each edge, In and Out;
//! - `near`: 2·LINEAR either side, In and Out: inside the old routines'
//!   1e-6 tolerance, so their misses here are tolerance-dependent;
//! - `on`: 0.5·LINEAR either side: the new domain must say On; the old
//!   routines answer only in or out, which is not scored.
//!
//! The table goes to `.scratch-conformance/p3b/domain_compare.csv`. The test
//! asserts only that the new side is right; the comparison is a report.

#[path = "domain_cases/mod.rs"]
mod domain_cases;

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Instant;

use domain_cases::{build_all, margin, poses, Built, CaseFace, Rng};
use geometry_engine::math::{Point3, Vector2};
use geometry_engine::operations::boolean::old_point_in_face_for_comparison;
use geometry_engine::operations::boolean_general::probe::{face_domain, FaceDomain};
use geometry_engine::operations::boolean_general::{tol, AnalyticSurface, Where};
use geometry_engine::operations::BooleanOptions;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::lmd::footpoint_in_face;

const L: f64 = tol::LINEAR;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Is {
    In,
    On,
    Out,
}

/// One point to classify, with the answer and its class.
struct Probe {
    p: Point3,
    want: Is,
    class: &'static str,
}

/// What one classifier said of a point.
#[derive(Clone, Copy, Debug)]
enum Said {
    Is(Is),
    Refused,
}

const CLASSIFIERS: [&str; 4] = [
    "new face_domain",
    "old is_point_in_face",
    "old Face::contains_point",
    "old footpoint_in_face",
];

fn onto(d: &FaceDomain, p: Point3) -> Point3 {
    d.eval(d.project(p))
}

/// The points of one face.
fn probes(b: &Built, cf: &CaseFace, d: &FaceDomain, rng: &mut Rng) -> Vec<Probe> {
    let pose = &b.pose;
    let mut out = Vec::new();
    let (lo, hi) = d.window();
    let span = hi - lo;
    let mut tries = 0;
    while out.len() < 48 && tries < 400 {
        tries += 1;
        let uv = Vector2::new(
            lo.x - 0.2 * span.x + 1.4 * span.x * rng.next(),
            lo.y - 0.2 * span.y + 1.4 * span.y * rng.next(),
        );
        let uv = match d.surface() {
            AnalyticSurface::Cone { .. } => Vector2::new(uv.x, uv.y.max(0.0)),
            AnalyticSurface::Sphere { .. } => Vector2::new(uv.x, uv.y.clamp(-1.5707, 1.5707)),
            _ => uv,
        };
        let p = d.eval(uv);
        if margin(cf, pose, p) < 0.05 {
            continue;
        }
        let want = if (cf.spec.inside)(pose.to_local(p)) {
            Is::In
        } else {
            Is::Out
        };
        out.push(Probe {
            p,
            want,
            class: "random",
        });
    }
    for l in 0..d.loop_count() {
        for k in 0..d.trim_count(l) {
            if d.trim_kind(l, k) != "edge" {
                continue;
            }
            for f in [0.25, 0.5, 0.75] {
                let (p, uv, _) = d.trim_at(l, k, f).unwrap();
                let (q, _, _) = d.trim_at(l, k, f + 1e-6).unwrap();
                let tangent = (q - p).normalize().unwrap();
                let across = d.outward(uv).cross(&tangent).normalize().unwrap();
                let side = |s: f64| (cf.spec.inside)(pose.to_local(onto(d, p + across * s)));
                let into = match (side(1e-2), side(-1e-2)) {
                    (true, false) => across,
                    (false, true) => -across,
                    _ => continue,
                };
                for (s, want, class) in [
                    (1e-3, Is::In, "mid"),
                    (-1e-3, Is::Out, "mid"),
                    (2.0 * L, Is::In, "near"),
                    (-2.0 * L, Is::Out, "near"),
                    (0.5 * L, Is::On, "on"),
                    (-0.5 * L, Is::On, "on"),
                ] {
                    out.push(Probe {
                        p: onto(d, p + into * s),
                        want,
                        class,
                    });
                }
            }
        }
    }
    out
}

fn ask(m: &BRepModel, cf: &CaseFace, d: &FaceDomain, which: usize, p: Point3) -> Said {
    let tolerance = BooleanOptions::default().common.tolerance;
    let yes_no = |r: Option<bool>| match r {
        Some(true) => Said::Is(Is::In),
        Some(false) => Said::Is(Is::Out),
        None => Said::Refused,
    };
    match which {
        0 => Said::Is(match d.locate(p) {
            Where::Inside(_) => Is::In,
            Where::Boundary => Is::On,
            Where::Outside => Is::Out,
        }),
        1 => yes_no(old_point_in_face_for_comparison(m, cf.face, &p, &tolerance).ok()),
        2 => {
            let face = m.faces.get(cf.face).unwrap();
            let Some(s) = m.surfaces.get(face.surface_id) else {
                return Said::Refused;
            };
            let Ok((u, v)) = s.closest_point(&p, tolerance) else {
                return Said::Refused;
            };
            yes_no(
                face.contains_point(u, v, &m.loops, &m.vertices, &m.edges, &m.surfaces)
                    .ok(),
            )
        }
        _ => yes_no(Some(footpoint_in_face(m, cf.face, &p))),
    }
}

/// One row's tally.
#[derive(Default)]
struct Tally {
    points: usize,
    wrong: usize,
    /// Misses at points off the kernel's own finite surface, whose foot it
    /// clamps onto the face: the old routines' setup, not their algorithm.
    off_kernel: usize,
    refused: usize,
    times: Vec<f64>,
    misses: Vec<String>,
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// The face family a face's label belongs to.
fn family(label: &str) -> &'static str {
    match label {
        "box x" | "box y" | "box z" | "side x" | "side y" => "plane rectangle",
        "cylinder bottom" | "cylinder top" | "cone cap" | "cut disk" | "notch bottom" => {
            "plane disk"
        }
        "holed z" => "plane with a hole",
        "notch top" | "notch floor" | "notch wall" => "plane cut by a curve",
        "cylinder side" => "cylinder",
        "hole" => "cylinder hole (reversed)",
        "notched side" => "cylinder across its seam",
        "cone side" => "cone",
        "sphere" => "sphere whole",
        "sphere zone" => "sphere zone with a pole",
        "torus" => "torus whole",
        _ => "other",
    }
}

#[test]
fn point_in_face_new_against_old() {
    const RUNS: usize = 5;
    let mut rows: BTreeMap<(&'static str, &'static str, usize), Tally> = BTreeMap::new();
    let mut builds: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut rng = Rng(0x0dd_ba11);
    let mut new_wrong = Vec::new();
    for pose in poses() {
        let mut m = BRepModel::new();
        for b in build_all(&mut m, pose) {
            for cf in &b.faces {
                let t0 = Instant::now();
                let d = face_domain(&m, cf.face).expect("the new domain");
                let fam = family(cf.spec.label);
                builds
                    .entry(fam)
                    .or_default()
                    .push(t0.elapsed().as_secs_f64() * 1e6);
                let ks = m
                    .surfaces
                    .get(m.faces.get(cf.face).unwrap().surface_id)
                    .unwrap();
                let tolerance = BooleanOptions::default().common.tolerance;
                for pr in probes(&b, cf, &d, &mut rng) {
                    // How far the point lies from the kernel surface's own
                    // (finite) point set.
                    let off = ks
                        .closest_point(&pr.p, tolerance)
                        .and_then(|(u, v)| ks.point_at(u, v))
                        .map_or(f64::INFINITY, |q| q.distance(&pr.p));
                    let off_kernel = off > tolerance.distance();
                    for which in 0..CLASSIFIERS.len() {
                        let mut said = Said::Refused;
                        let mut ts = Vec::with_capacity(RUNS);
                        for _ in 0..RUNS {
                            let t = Instant::now();
                            said = ask(&m, cf, &d, which, pr.p);
                            ts.push(t.elapsed().as_secs_f64() * 1e6);
                        }
                        let row = rows.entry((fam, pr.class, which)).or_default();
                        row.points += 1;
                        row.times.push(median(ts));
                        let right = match said {
                            Said::Refused => {
                                row.refused += 1;
                                false
                            }
                            Said::Is(got) if which == 0 => got == pr.want,
                            // The old routines answer in or out; on the
                            // boundary either is taken.
                            Said::Is(got) => pr.want == Is::On || got == pr.want,
                        };
                        if !right {
                            row.wrong += 1;
                            if off_kernel && which != 0 {
                                row.off_kernel += 1;
                            }
                            let note = format!(
                                "{} / {} pose {:?}: {:?} at {:?}, want {:?} ({:.1e} off the kernel surface)",
                                b.name, cf.spec.label, pose.t, said, pr.p, pr.want, off
                            );
                            if which == 0 {
                                new_wrong.push(note.clone());
                            }
                            if row.misses.len() < 6 {
                                row.misses.push(note);
                            }
                        }
                    }
                }
            }
        }
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.scratch-conformance/p3b/domain_compare.csv");
    let mut f = std::fs::File::create(&path).expect("csv");
    writeln!(
        f,
        "family,class,classifier,points,wrong,wrong_off_kernel_surface,refused,median_us"
    )
    .unwrap();
    for ((fam, class, which), t) in &rows {
        writeln!(
            f,
            "{fam},{class},{},{},{},{},{},{:.2}",
            CLASSIFIERS[*which],
            t.points,
            t.wrong,
            t.off_kernel,
            t.refused,
            median(t.times.clone())
        )
        .unwrap();
    }
    for (fam, b) in &builds {
        writeln!(
            f,
            "{fam},domain build,new face_domain,{},0,0,0,{:.2}",
            b.len(),
            median(b.clone())
        )
        .unwrap();
        println!(
            "{fam:28} domain build: {} faces, median {:.2} us",
            b.len(),
            median(b.clone())
        );
    }
    for ((fam, class, which), t) in &rows {
        println!(
            "{fam:28} {class:6} {:26} {:5} wrong {:4} (off kernel {:4}) refused {:3} median {:8.2} us",
            CLASSIFIERS[*which],
            t.points,
            t.wrong,
            t.off_kernel,
            t.refused,
            median(t.times.clone())
        );
        for m in &t.misses {
            println!("      {m}");
        }
    }
    assert!(
        new_wrong.is_empty(),
        "the new domain is wrong on {}: {:?}",
        new_wrong.len(),
        &new_wrong[..new_wrong.len().min(10)]
    );
}

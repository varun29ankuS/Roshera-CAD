use super::*;

// ── Nesting a split planar face's regions into faces with holes ─────────
//
// The planar arrangement walks every cycle of a face's boundary-plus-cuts
// graph. Each connected piece of that graph contributes its bounded regions
// (counter-clockwise cycles) and one outer boundary (a clockwise cycle). A
// piece lying inside a region of ANOTHER piece -- a pre-existing hole, a
// pocket opening, a slot whose end a cut has bitten into -- is a hole of
// that region, and its hole loop is exactly that piece's clockwise outer
// boundary: for a slot bitten by a cylinder rim it is the boundary of
// (slot ∪ lobe), which no repair pass that attaches whole regions as holes
// can produce.
//
// So, per planar face:
//   1. every clockwise cycle becomes a hole of the smallest region of
//      another piece that encloses it (none encloses the face's own outer
//      boundary);
//   2. each region, with its holes, gets an interior point in its material;
//   3. a region whose interior point lies outside the ORIGINAL face -- in
//      one of its pre-existing holes, or beyond its outer loop -- bounds
//      void, not material, and is dropped. The test is
//      `PlanarBoundary::side` over every loop of the original face.

/// One face a split planar face becomes: its outer boundary, its holes and
/// a point in its material.
#[derive(Debug, Clone)]
pub(super) struct NestedPlanarRegion {
    pub(super) boundary: Vec<(EdgeId, bool)>,
    pub(super) holes: Vec<Vec<(EdgeId, bool)>>,
    /// `None` for a sliver too thin to hold a point clear of its boundary:
    /// it is kept (its side cannot be read) and classification picks its
    /// own point.
    pub(super) interior_point: Option<Point3>,
}

/// Points each curved cycle edge is sampled at for the containment and
/// interior-point polygons.
const CURVED_EDGE_SAMPLES: usize = 32;

/// Horizontal slabs searched for a region's interior point (the tallest).
const MAX_SCAN_SLABS: usize = 32;

/// Nest the arrangement cycles of planar face `face_id` into faces with
/// holes and drop the regions that bound void. `None` when the face is not
/// planar, its boundary cannot be read, a cycle cannot be projected, or no
/// region would survive -- the caller then keeps its previous handling.
pub(super) fn nest_planar_regions(
    model: &BRepModel,
    face_id: FaceId,
    cycles: &[super::face_arrangement::ArrangementCycle],
    tolerance: &Tolerance,
) -> Option<Vec<NestedPlanarRegion>> {
    let original = PlanarBoundary::of_face(model, face_id, tolerance)?;
    let frame = original.frame;
    let polygons: Vec<Vec<(f64, f64)>> = cycles
        .iter()
        .map(|c| cycle_polygon(model, &frame, &c.edges))
        .collect::<Option<_>>()?;
    let pieces = connected_pieces(model, cycles)?;
    let areas: Vec<f64> = polygons.iter().map(|p| shoelace(p).abs()).collect();

    // 1. Each clockwise cycle → hole of the smallest enclosing region of
    //    another piece.
    let mut holes: Vec<Vec<usize>> = vec![Vec::new(); cycles.len()];
    for (h, cycle) in cycles.iter().enumerate() {
        if cycle.counter_clockwise {
            continue;
        }
        let Some(&probe) = polygons[h].first() else {
            continue;
        };
        let enclosing = cycles
            .iter()
            .enumerate()
            .filter(|(r, c)| {
                c.counter_clockwise
                    && pieces[*r] != pieces[h]
                    && crate::math::point_in_polygon_2d(probe.0, probe.1, &polygons[*r])
            })
            .min_by(|(a, _), (b, _)| {
                areas[*a]
                    .partial_cmp(&areas[*b])
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(r, _)| r);
        if let Some(r) = enclosing {
            holes[r].push(h);
        }
    }

    // 2 + 3. Interior point per region; keep the ones on the original
    //        face's material.
    let mut out = Vec::new();
    for (r, cycle) in cycles.iter().enumerate() {
        if !cycle.counter_clockwise {
            continue;
        }
        let hole_polys: Vec<&[(f64, f64)]> =
            holes[r].iter().map(|&h| polygons[h].as_slice()).collect();
        let interior = interior_point_2d(&polygons[r], &hole_polys, tolerance.distance());
        let side = interior.map(|p| original.side(p, tolerance));
        if pipeline_trace_enabled() {
            let eids: Vec<EdgeId> = cycle.edges.iter().map(|&(e, _)| e).collect();
            eprintln!(
                "[bool]     nest: face={face_id} region {r} edges={eids:?} holes={:?} \
                 interior={interior:?} side={side:?}",
                holes[r]
            );
        }
        if side == Some(PlanarSide::Outside) {
            continue;
        }
        out.push(NestedPlanarRegion {
            boundary: cycle.edges.clone(),
            holes: holes[r].iter().map(|&h| cycles[h].edges.clone()).collect(),
            interior_point: interior.map(|(x, y)| frame.origin + frame.u * x + frame.v * y),
        });
    }
    (!out.is_empty()).then_some(out)
}

/// A cycle as a 2D polygon in `frame`: each line edge contributes its
/// walk-start vertex, each curved edge `CURVED_EDGE_SAMPLES` points along
/// its walk.
fn cycle_polygon(
    model: &BRepModel,
    frame: &PlaneFrame,
    cycle: &[(EdgeId, bool)],
) -> Option<Vec<(f64, f64)>> {
    use crate::primitives::curve::Line;
    let mut poly = Vec::new();
    for &(edge_id, forward) in cycle {
        let edge = model.edges.get(edge_id)?;
        let curve = model.curves.get(edge.curve_id)?;
        let (a, b) = (edge.param_range.start, edge.param_range.end);
        let samples = if curve.as_any().downcast_ref::<Line>().is_some() {
            1
        } else {
            CURVED_EDGE_SAMPLES
        };
        for k in 0..samples {
            let f = k as f64 / samples as f64;
            let t = if forward {
                a + (b - a) * f
            } else {
                b - (b - a) * f
            };
            poly.push(frame.project(curve.point_at(t).ok()?));
        }
    }
    (poly.len() >= 3).then_some(poly)
}

/// The connected piece of the arrangement each cycle belongs to: cycles
/// sharing a vertex are in one piece. `None` when an edge is missing.
fn connected_pieces(
    model: &BRepModel,
    cycles: &[super::face_arrangement::ArrangementCycle],
) -> Option<Vec<usize>> {
    let mut parent: HashMap<VertexId, VertexId> = HashMap::new();
    fn root(parent: &mut HashMap<VertexId, VertexId>, v: VertexId) -> VertexId {
        let mut r = v;
        while let Some(&p) = parent.get(&r) {
            if p == r {
                break;
            }
            r = p;
        }
        // Path compression.
        let mut c = v;
        while let Some(&p) = parent.get(&c) {
            if p == c {
                break;
            }
            parent.insert(c, r);
            c = p;
        }
        r
    }
    for cycle in cycles {
        for &(edge_id, _) in &cycle.edges {
            let edge = model.edges.get(edge_id)?;
            let (s, e) = (edge.start_vertex, edge.end_vertex);
            parent.entry(s).or_insert(s);
            parent.entry(e).or_insert(e);
            let (rs, re) = (root(&mut parent, s), root(&mut parent, e));
            if rs != re {
                // The smaller id roots the union: deterministic.
                let (lo, hi) = if rs < re { (rs, re) } else { (re, rs) };
                parent.insert(hi, lo);
            }
        }
    }
    cycles
        .iter()
        .map(|cycle| {
            let &(edge_id, _) = cycle.edges.first()?;
            let edge = model.edges.get(edge_id)?;
            Some(root(&mut parent, edge.start_vertex) as usize)
        })
        .collect()
}

fn shoelace(poly: &[(f64, f64)]) -> f64 {
    let n = poly.len();
    0.5 * (0..n)
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
}

/// A point inside `outer` and outside every hole, well clear of the
/// boundary. The polygons' vertex heights cut the plane into horizontal
/// slabs; inside one slab no edge starts or ends, so each material run
/// (even-odd over the outer and hole polygons together) is a trapezoid. The
/// point is the centre of the run, on its slab's mid-line, that maximises
/// min(run width, slab height). `None` when no run is wider and taller than
/// `min_size`.
fn interior_point_2d(
    outer: &[(f64, f64)],
    holes: &[&[(f64, f64)]],
    min_size: f64,
) -> Option<(f64, f64)> {
    let polys: Vec<&[(f64, f64)]> = std::iter::once(outer)
        .chain(holes.iter().copied())
        .collect();
    let mut ys: Vec<f64> = polys.iter().flat_map(|p| p.iter().map(|q| q.1)).collect();
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    ys.dedup_by(|a, b| (*a - *b).abs() <= min_size);
    let mut slabs: Vec<(f64, f64)> = ys
        .windows(2)
        .map(|w| (w[0], w[1]))
        .filter(|(lo, hi)| hi - lo > min_size)
        .collect();
    // The tallest slabs first; a region with many arc samples has many thin
    // slabs, and the best point lies in a tall one.
    slabs.sort_by(|a, b| {
        (b.1 - b.0)
            .partial_cmp(&(a.1 - a.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    slabs.truncate(MAX_SCAN_SLABS);
    let mut best: Option<((f64, f64), f64)> = None;
    for (lo, hi) in slabs {
        let y = 0.5 * (lo + hi);
        let mut xs: Vec<f64> = Vec::new();
        for poly in &polys {
            let n = poly.len();
            for i in 0..n {
                let (a, b) = (poly[i], poly[(i + 1) % n]);
                if (a.1 > y) != (b.1 > y) {
                    xs.push(a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0));
                }
            }
        }
        xs.sort_by(|p, q| p.partial_cmp(q).unwrap_or(std::cmp::Ordering::Equal));
        for run in xs.chunks_exact(2) {
            let score = (run[1] - run[0]).min(hi - lo);
            if score > min_size && best.map_or(true, |(_, s)| score > s) {
                best = Some(((0.5 * (run[0] + run[1]), y), score));
            }
        }
    }
    best.map(|(p, _)| p)
}

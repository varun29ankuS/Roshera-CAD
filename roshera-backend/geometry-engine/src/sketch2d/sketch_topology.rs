//! Sketch topology analysis and management
//!
//! This module provides tools for analyzing the topological structure of 2D sketches,
//! including loop detection, connectivity analysis, and region identification.
//!
//! # Key Features
//!
//! - Loop detection and classification (inner/outer)
//! - Connectivity graph construction
//! - Region identification and nesting
//! - Profile extraction for 3D operations
//! - Topological validation
//!
//! Indexed access into edge-list and vertex-sample arrays for sketch
//! connectivity analysis is the canonical idiom — all `arr[i]` sites use
//! indices bounded by graph node count. Matches the numerical-kernel
//! pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use super::constraints::EntityRef;
use super::line2d::LineGeometry;
use super::{Point2d, Sketch2dError, Sketch2dResult, SketchEntity2d, Tolerance2d, Vector2d};

/// Two profile-curve ENDPOINTS closer than this are one join (mm).
///
/// This is the single join distance of the sketch-to-solid path: the
/// topology walker closes loops at it, the profile-contact check divides
/// out joins at it, and the analytic materialiser welds every join it
/// accepted to one exact point (a straight edge's end moves onto the
/// curved edge's end; see [`ProfileExtractor::analytic_loop_edges`]).
///
/// Why 1e-4 mm (0.1 µm): an arc given by centre, radius and angles has
/// computed endpoints, and an agent that types coordinates to four
/// decimals rounds each by up to 5e-5 mm — so an arc that is MEANT to
/// end on a line end sits ~1e-6 .. 7e-5 mm off it (CADGenBench 101,
/// 2026-12-04: 5e-6 off at R100 from 7-digit angles). The old walker
/// used 1e-6 and refused every such loop as "Open". Two ends further
/// apart than this are NOT joined: the refusal names both ends and the
/// gap, never silently bridges a real miss.
pub const SKETCH_JOIN_TOLERANCE: f64 = 1e-4;

/// Type of sketch entity edge
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeType {
    Line,
    Arc,
    Circle,
    Spline,
    Ellipse,
    PolylineSegment(usize), // Index of segment in polyline
}

/// A directed edge in the topology graph
#[derive(Debug, Clone, PartialEq)]
pub struct TopologyEdge {
    /// Entity reference
    pub entity: EntityRef,
    /// Edge type
    pub edge_type: EdgeType,
    /// Start point
    pub start: Point2d,
    /// End point
    pub end: Point2d,
    /// Direction (forward or reverse relative to entity)
    pub forward: bool,
    /// Parameter range on entity [t_start, t_end]
    pub param_range: Option<(f64, f64)>,
    /// Entity-extent bounding box, for edge types whose true extent is
    /// not spanned by their endpoints. A full circle's start and end
    /// are the SAME point (degenerate bounds, zero area, broken
    /// containment); an arc bulges past its chord by the sagitta.
    /// `None` for line/polyline edges, whose endpoints are exact.
    pub bounds_hint: Option<(Point2d, Point2d)>,
    /// A point strictly INTERIOR to the edge (arc midpoint, spline
    /// mid-parameter sample) for curved edge types. Winding
    /// classification (`loop_is_ccw`) threads it into the loop's
    /// vertex polygon so all-curved loops — whose chord polygons
    /// collapse (a two-arc lens has two cancelling chords) — still
    /// classify exactly. `None` for straight edges, whose endpoints
    /// already carry the geometry (SKETCH-DCM #45 follow-ups A).
    pub interior_hint: Option<Point2d>,
    /// The edge's true point set, for every question that must not read
    /// the chord `start → end` as the edge: whether a point lies inside a
    /// loop ([`SketchTopology`] region nesting) and which side of a
    /// revolve axis the edge reaches.
    pub curve: EdgeCurve,
}

/// The exact geometry of a [`TopologyEdge`].
///
/// History (2026-12-22, CADGenBench 105 #39 and 110 #67): region nesting
/// cast its ray against each edge's CHORD. An arc that bulges past its
/// chord read as its chord, so a bore circle sitting in the bulge of an
/// outline lobe was judged OUTSIDE the outline, became a region of its
/// own, was extruded as a solid disc and union-folded into the plate,
/// filling its own hole -- six bores sketched, two made, `sound: true`.
#[derive(Debug, Clone, PartialEq)]
pub enum EdgeCurve {
    /// A straight segment: the chord IS the edge.
    Straight,
    /// A circular arc: `center + radius·(cos θ, sin θ)` for
    /// `θ = start_angle + f·sweep`, `f ∈ [0, 1]`. `sweep` is signed:
    /// positive counter-clockwise. `start_angle + sweep` lands on the
    /// edge's `end`.
    Arc {
        center: Point2d,
        radius: f64,
        start_angle: f64,
        sweep: f64,
    },
    /// A full circle (a single-edge closed loop).
    Circle { center: Point2d, radius: f64 },
    /// A full ellipse (a single-edge closed loop); `rotation` is the
    /// major axis' angle from +x.
    Ellipse {
        center: Point2d,
        semi_major: f64,
        semi_minor: f64,
        rotation: f64,
    },
    /// A spline, flattened: `points` run from the edge's `start` to its
    /// `end` along the curve, and no point of the curve lies further than
    /// `deviation` from that polyline as measured at every interval's
    /// mid-parameter. Containment never decides a point closer to the
    /// polyline than twice `deviation` (see `point_in_loop`).
    Flattened {
        points: Vec<Point2d>,
        deviation: f64,
    },
}

/// Samples per spline edge for [`EdgeCurve::Flattened`].
const SPLINE_FLATTEN_SAMPLES: usize = 256;

impl EdgeCurve {
    /// The point at fraction `f ∈ [0, 1]` along the edge from `start` to
    /// `end` (closed curves: from their parametric origin round once).
    fn point_at(&self, start: Point2d, end: Point2d, f: f64) -> Point2d {
        match self {
            EdgeCurve::Straight => Point2d::new(
                start.x + f * (end.x - start.x),
                start.y + f * (end.y - start.y),
            ),
            EdgeCurve::Arc {
                center,
                radius,
                start_angle,
                sweep,
            } => {
                let a = start_angle + f * sweep;
                Point2d::new(center.x + radius * a.cos(), center.y + radius * a.sin())
            }
            EdgeCurve::Circle { center, radius } => {
                let a = f * std::f64::consts::TAU;
                Point2d::new(center.x + radius * a.cos(), center.y + radius * a.sin())
            }
            EdgeCurve::Ellipse {
                center,
                semi_major,
                semi_minor,
                rotation,
            } => {
                let t = f * std::f64::consts::TAU;
                let (x, y) = (semi_major * t.cos(), semi_minor * t.sin());
                let (s, c) = rotation.sin_cos();
                Point2d::new(center.x + x * c - y * s, center.y + x * s + y * c)
            }
            EdgeCurve::Flattened { points, .. } => {
                let n = points.len();
                if n == 0 {
                    return start;
                }
                let x = f.clamp(0.0, 1.0) * (n - 1) as f64;
                let i = (x.floor() as usize).min(n.saturating_sub(2));
                let (a, b) = (points[i], points[(i + 1).min(n - 1)]);
                let t = x - i as f64;
                Point2d::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y))
            }
        }
    }
}

/// Even-odd crossing of the +x ray from `p` with the segment `a → b`,
/// half-open in y so a ray through a shared vertex counts once.
fn ray_crosses_segment(p: Point2d, a: Point2d, b: Point2d) -> bool {
    let (y_min, y_max, x_at_min, x_at_max) = if a.y <= b.y {
        (a.y, b.y, a.x, b.x)
    } else {
        (b.y, a.y, b.x, a.x)
    };
    if y_min == y_max || p.y < y_min || p.y >= y_max {
        return false;
    }
    let t = (p.y - y_min) / (y_max - y_min);
    x_at_min + t * (x_at_max - x_at_min) > p.x
}

/// Distance from `p` to the segment `a → b`.
fn distance_to_segment(p: Point2d, a: Point2d, b: Point2d) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.x - (a.x + t * dx)).hypot(p.y - (a.y + t * dy))
}

/// A vertex in the topology graph
#[derive(Debug, Clone)]
pub struct TopologyVertex {
    /// Position
    pub position: Point2d,
    /// Connected edges (edge index, outgoing direction)
    pub edges: Vec<(usize, bool)>,
}

/// A closed loop in the sketch
#[derive(Debug, Clone)]
pub struct SketchLoop {
    /// Edges forming the loop (in order)
    pub edges: Vec<usize>,
    /// Per-edge traversal direction along the walk: `true` when the
    /// loop traverses `edges[i]` start→end, `false` end→start. A walk
    /// can legitimately consume edges either way (two lines meeting at
    /// their shared START, a polyline drawn clockwise, …), so loop
    /// order alone is not enough to materialise the boundary —
    /// consumers MUST orient each edge's samples by this flag.
    pub orientations: Vec<bool>,
    /// Whether the walk is oriented GEOMETRICALLY counter-clockwise.
    /// This is true winding (SKETCH-DCM #45 follow-ups A fixed the
    /// legacy inverted trapezoid-sign convention at the root): the
    /// classification is exact-predicate-based over the walk's vertex
    /// polygon threaded with the curved edges' interior witnesses, so
    /// all-arc loops classify correctly too. Single-edge closed loops
    /// (full circle / ellipse / closed spline) have no walk direction
    /// of their own and report `true` — kernel curves are
    /// parameterised CCW.
    pub is_ccw: bool,
    /// ABSOLUTE area enclosed by the loop (chord-polygon measure with
    /// a bounds fallback for single-edge loops; winding-independent —
    /// use `is_ccw` for orientation).
    pub area: f64,
    /// Bounding box of the loop
    pub bounds: (Point2d, Point2d),
}

/// A region bounded by loops
#[derive(Debug, Clone)]
pub struct SketchRegion {
    /// Outer boundary loop
    pub outer_loop: usize,
    /// Inner holes
    pub inner_loops: Vec<usize>,
    /// Total area (outer - holes)
    pub area: f64,
    /// Nesting level (0 for outermost)
    pub depth: usize,
}

/// Classification of a sketch profile
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileType {
    /// Single closed region
    Simple,
    /// Multiple disjoint regions
    Disjoint,
    /// Nested regions (with holes)
    Nested,
    /// Open curves (cannot form region)
    Open,
    /// Mixed open and closed
    Mixed,
}

/// Sketch topology analysis result
pub struct SketchTopology {
    /// All edges in the topology
    edges: Vec<TopologyEdge>,
    /// Detected loops
    loops: Vec<SketchLoop>,
    /// Detected regions
    regions: Vec<SketchRegion>,
    /// Profile classification
    profile_type: ProfileType,
    /// Connectivity issues
    issues: Vec<TopologyIssue>,
    /// Join (vertex) id of each edge's `[start, end]`: ends within
    /// [`SKETCH_JOIN_TOLERANCE`] of the same seed share one id.
    edge_joins: Vec<[usize; 2]>,
    /// Position of each join: its seed endpoint.
    join_positions: Vec<Point2d>,
    /// Number of edge ends incident to each join (a closed single-edge
    /// curve contributes both of its ends to its own join).
    join_degree: Vec<usize>,
    /// The join distance this topology was built with.
    join_tolerance: f64,
}

/// Topology analysis issues
#[derive(Debug, Clone)]
pub enum TopologyIssue {
    /// Disconnected component
    DisconnectedComponent { entities: Vec<EntityRef> },
    /// Self-intersection detected
    SelfIntersection { entity: EntityRef, point: Point2d },
    /// T-junction (edge ends in middle of another)
    TJunction {
        edge1: EntityRef,
        edge2: EntityRef,
        point: Point2d,
    },
    /// Two dangling ends (each the end of exactly one curve) that are
    /// each other's nearest dangling end but further apart than the join
    /// tolerance: the profile does not close there. `points[0]` is the
    /// end of `entity1`, `points[1]` the end of `entity2`.
    Gap {
        entity1: EntityRef,
        entity2: EntityRef,
        distance: f64,
        points: [Point2d; 2],
    },
    /// Overlapping edges
    Overlap {
        entity1: EntityRef,
        entity2: EntityRef,
    },
}

impl SketchTopology {
    /// Analyze sketch topology
    pub fn analyze(sketch: &super::Sketch, tolerance: &Tolerance2d) -> Sketch2dResult<Self> {
        let mut topology = Self {
            edges: Vec::new(),
            loops: Vec::new(),
            regions: Vec::new(),
            profile_type: ProfileType::Open,
            issues: Vec::new(),
            edge_joins: Vec::new(),
            join_positions: Vec::new(),
            join_degree: Vec::new(),
            join_tolerance: tolerance.distance.max(SKETCH_JOIN_TOLERANCE),
        };

        // Build edge list from sketch entities
        topology.build_edges(sketch)?;

        // Build vertex connectivity
        topology.build_vertices(tolerance)?;

        // Find loops
        topology.find_loops()?;

        // Find regions
        topology.find_regions()?;

        // Classify profile
        topology.classify_profile();

        // Check for issues
        topology.check_issues(tolerance);

        Ok(topology)
    }

    /// Build edges from sketch entities.
    ///
    /// Construction (guide) entities are SKIPPED entirely (SKETCH-DCM
    /// #45 Slice 6): they are solver-real but profile-invisible — a
    /// construction circle must never nest as a bore, a construction
    /// guide line must never close or break a loop, and the extrude
    /// bridge (which consumes these loops) therefore never sees them.
    fn build_edges(&mut self, sketch: &super::Sketch) -> Sketch2dResult<()> {
        // Add line edges
        for entry in sketch.lines().iter() {
            let line = entry.value();
            if line.is_construction {
                continue;
            }
            match &line.geometry {
                LineGeometry::Infinite(_) => {
                    // Skip infinite lines in topology
                }
                LineGeometry::Ray(_) => {
                    // Skip rays in topology
                }
                LineGeometry::Segment(seg) => {
                    self.edges.push(TopologyEdge {
                        entity: EntityRef::Line(line.id),
                        edge_type: EdgeType::Line,
                        start: seg.start,
                        end: seg.end,
                        forward: true,
                        param_range: Some((0.0, 1.0)),
                        bounds_hint: None,
                        interior_hint: None,
                        curve: EdgeCurve::Straight,
                    });
                }
            }
        }

        // Add arc edges
        for entry in sketch.arcs().iter() {
            let arc = entry.value();
            if arc.is_construction {
                continue;
            }
            let start = arc.arc.start_point();
            let end = arc.arc.end_point();

            self.edges.push(TopologyEdge {
                entity: EntityRef::Arc(arc.id),
                edge_type: EdgeType::Arc,
                start,
                end,
                forward: true,
                param_range: Some((arc.arc.start_angle, arc.arc.end_angle)),
                bounds_hint: Some(arc.bounding_box()),
                interior_hint: Some(arc.arc.midpoint()),
                curve: EdgeCurve::Arc {
                    center: arc.arc.center,
                    radius: arc.arc.radius,
                    start_angle: arc.arc.start_angle,
                    sweep: if arc.arc.ccw {
                        arc.arc.sweep_angle()
                    } else {
                        -arc.arc.sweep_angle()
                    },
                },
            });
        }

        // Add circle edges (closed loops)
        for entry in sketch.circles().iter() {
            let circle = entry.value();
            if circle.is_construction {
                continue;
            }
            let start =
                circle
                    .circle
                    .point_at(0.0)
                    .map_err(|e| Sketch2dError::InvalidParameter {
                        parameter: "circle_start".to_string(),
                        value: "0.0".to_string(),
                        constraint: format!("Failed to get circle start point: {}", e),
                    })?;

            self.edges.push(TopologyEdge {
                entity: EntityRef::Circle(circle.id),
                edge_type: EdgeType::Circle,
                start,
                end: start, // Closed
                forward: true,
                param_range: Some((0.0, 2.0 * std::f64::consts::PI)),
                bounds_hint: Some(circle.bounding_box()),
                // Single-edge closed loop: winding is set by kernel
                // convention in `find_loops`, no witness needed.
                interior_hint: None,
                curve: EdgeCurve::Circle {
                    center: circle.circle.center,
                    radius: circle.circle.radius,
                },
            });
        }

        // Add rectangle edges (4 segments)
        for entry in sketch.rectangles().iter() {
            let rect = entry.value();
            if rect.is_construction {
                continue;
            }
            let corners = rect.rectangle.corners();

            for i in 0..4 {
                let next = (i + 1) % 4;
                self.edges.push(TopologyEdge {
                    entity: EntityRef::Rectangle(rect.id),
                    edge_type: EdgeType::Line,
                    start: corners[i],
                    end: corners[next],
                    forward: true,
                    param_range: Some((i as f64, next as f64)),
                    bounds_hint: None,
                    interior_hint: None,
                    curve: EdgeCurve::Straight,
                });
            }
        }

        // Add polyline edges
        for entry in sketch.polylines().iter() {
            let polyline = entry.value();
            if polyline.is_construction {
                continue;
            }
            let vertices = &polyline.polyline.vertices;

            let n = if polyline.polyline.is_closed {
                vertices.len()
            } else {
                vertices.len() - 1
            };

            for i in 0..n {
                let next = if i == vertices.len() - 1 { 0 } else { i + 1 };

                self.edges.push(TopologyEdge {
                    entity: EntityRef::Polyline(polyline.id),
                    edge_type: EdgeType::PolylineSegment(i),
                    start: vertices[i],
                    end: vertices[next],
                    forward: true,
                    param_range: Some((i as f64, next as f64)),
                    bounds_hint: None,
                    interior_hint: None,
                    curve: EdgeCurve::Straight,
                });
            }
        }

        // Add spline edges. The oriented loop walker chains edges by
        // endpoint coincidence, and the profile materialiser samples
        // `Spline2d::evaluate` over the recorded param range — so
        // splines participate in closed profiles like any other curve.
        // A closed spline (start ≈ end) forms a single-edge loop
        // exactly like a circle. The bounds hint covers the
        // control-polygon box (the curve lies inside its control
        // hull), keeping loop bounds and containment honest for curves
        // that bulge past their chord.
        for entry in sketch.splines().iter() {
            let spline = entry.value();
            if spline.is_construction {
                continue;
            }
            let (start, end) = match (spline.spline.evaluate(0.0), spline.spline.evaluate(1.0)) {
                (Ok(s), Ok(e)) => (s, e),
                _ => continue, // unevaluable spline cannot bound a profile
            };
            // Flattened for containment: the polyline through
            // SPLINE_FLATTEN_SAMPLES + 1 curve points, and the largest
            // distance of an interval's mid-parameter point from its chord.
            let n = SPLINE_FLATTEN_SAMPLES;
            let mut points = Vec::with_capacity(n + 1);
            let mut deviation: f64 = 0.0;
            let mut evaluable = true;
            for i in 0..=n {
                match spline.spline.evaluate(i as f64 / n as f64) {
                    Ok(p) => points.push(p),
                    Err(_) => evaluable = false,
                }
            }
            for i in 0..n {
                match (
                    spline.spline.evaluate((i as f64 + 0.5) / n as f64),
                    points.get(i),
                    points.get(i + 1),
                ) {
                    (Ok(m), Some(&a), Some(&b)) => {
                        deviation = deviation.max(distance_to_segment(m, a, b));
                    }
                    _ => evaluable = false,
                }
            }
            if !evaluable {
                continue; // unevaluable spline cannot bound a profile
            }
            self.edges.push(TopologyEdge {
                entity: EntityRef::Spline(spline.id),
                edge_type: EdgeType::Spline,
                start,
                end,
                forward: true,
                param_range: Some((0.0, 1.0)),
                bounds_hint: Some(spline.bounding_box()),
                interior_hint: spline.spline.evaluate(0.5).ok(),
                curve: EdgeCurve::Flattened { points, deviation },
            });
        }

        // Add ellipse edges (closed single-edge loops, like circles).
        // Param range is the angle convention of `Ellipse2d::evaluate`
        // (0..2pi); the bounds hint carries the rotated extents.
        for entry in sketch.ellipses().iter() {
            let ellipse = entry.value();
            if ellipse.is_construction {
                continue;
            }
            let start = ellipse.ellipse.evaluate(0.0);
            self.edges.push(TopologyEdge {
                entity: EntityRef::Ellipse(ellipse.id),
                edge_type: EdgeType::Ellipse,
                start,
                end: start, // closed
                forward: true,
                param_range: Some((0.0, 2.0 * std::f64::consts::PI)),
                bounds_hint: Some(ellipse.bounding_box()),
                // Single-edge closed loop: CCW by kernel convention.
                interior_hint: None,
                curve: EdgeCurve::Ellipse {
                    center: ellipse.ellipse.center,
                    semi_major: ellipse.ellipse.semi_major,
                    semi_minor: ellipse.ellipse.semi_minor,
                    rotation: ellipse.ellipse.rotation,
                },
            });
        }

        Ok(())
    }

    /// Build the join (vertex) graph: every edge end is assigned to a
    /// join, and ends within the join tolerance of a join's SEED share
    /// it (so a join's ends lie within twice the tolerance of each
    /// other — never a chain that creeps across the sketch).
    ///
    /// History (2026-12-05, CADGenBench K2): this used to key vertices
    /// by `round(x / 1e-10) as i32`. At 1e-10 every coordinate beyond
    /// ±0.21 mm saturated the cast to `i32::MIN`/`MAX`, so nearly every
    /// endpoint of a real sketch hashed into one of four buckets: no
    /// vertex ever had degree 1, and an open profile reported
    /// `open_endpoints: []` beside "Open". Joins are now decided by
    /// distance, once, and the loop walk reads the same joins.
    fn build_vertices(&mut self, _tolerance: &Tolerance2d) -> Sketch2dResult<()> {
        let tol = self.join_tolerance;
        // Ends sorted by x: a seed's candidates lie in an x-window of
        // width `tol`, so the sweep is near-linear in practice.
        let mut ends: Vec<(usize, usize, Point2d)> = Vec::with_capacity(self.edges.len() * 2);
        for (edge_idx, edge) in self.edges.iter().enumerate() {
            ends.push((edge_idx, 0, edge.start));
            ends.push((edge_idx, 1, edge.end));
        }
        ends.sort_by(|a, b| {
            a.2.x
                .partial_cmp(&b.2.x)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
                .then(a.1.cmp(&b.1))
        });
        let mut edge_joins = vec![[usize::MAX; 2]; self.edges.len()];
        let mut join_positions: Vec<Point2d> = Vec::new();
        for i in 0..ends.len() {
            let (ei, side, p) = ends[i];
            if edge_joins[ei][side] != usize::MAX {
                continue;
            }
            let join = join_positions.len();
            join_positions.push(p);
            edge_joins[ei][side] = join;
            for &(ej, side_j, q) in ends.iter().skip(i + 1) {
                if q.x - p.x > tol {
                    break;
                }
                if edge_joins[ej][side_j] == usize::MAX && p.distance_to(&q) <= tol {
                    edge_joins[ej][side_j] = join;
                }
            }
        }
        let mut join_degree = vec![0usize; join_positions.len()];
        for joins in &edge_joins {
            join_degree[joins[0]] += 1;
            join_degree[joins[1]] += 1;
        }
        self.edge_joins = edge_joins;
        self.join_positions = join_positions;
        self.join_degree = join_degree;
        Ok(())
    }

    /// The join distance this topology closed loops at.
    pub fn join_tolerance(&self) -> f64 {
        self.join_tolerance
    }

    /// Join id of an edge's start (`end == false`) or end.
    fn join_of(&self, edge_idx: usize, end: bool) -> usize {
        self.edge_joins
            .get(edge_idx)
            .map(|j| j[usize::from(end)])
            .unwrap_or(usize::MAX)
    }

    /// Find all closed loops by oriented boundary walking.
    ///
    /// History: the original implementation alternated between an
    /// edge's `end` and `start` by PATH-LENGTH PARITY rather than by
    /// the direction the walk actually traversed each edge. On the
    /// most ordinary input imaginable — a rectangle of four
    /// head-to-tail edges — the cursor reversed after the first hop,
    /// dead-ended, and found nothing; a lone circle (start == end,
    /// degree-2 self-vertex) couldn't seed a loop either. The module
    /// compiled, looked finished, and had never extracted a loop from
    /// a normal profile — discovered 2026-06-12 when the csketch →
    /// solid bridge became its first production caller.
    fn find_loops(&mut self) -> Sketch2dResult<()> {
        let mut visited_edges = vec![false; self.edges.len()];
        let mut loops = Vec::new();

        for start_edge in 0..self.edges.len() {
            if visited_edges[start_edge] {
                continue;
            }

            // Single-edge closed loop: a full circle (or closed spline
            // edge) closes onto itself and needs no walk. It has no
            // walk direction of its own; the kernel parameterises
            // closed curves CCW, so the loop reports that convention
            // (pinned by `lone_circle_loop_is_ccw_by_kernel_convention`).
            if self.join_of(start_edge, false) == self.join_of(start_edge, true) {
                visited_edges[start_edge] = true;
                let edges = vec![start_edge];
                let orientations = vec![true];
                let area = self.calculate_loop_area(&edges, &orientations);
                let bounds = self.calculate_loop_bounds(&edges);
                loops.push(SketchLoop {
                    edges,
                    orientations,
                    is_ccw: true,
                    area: area.abs(),
                    bounds,
                });
                continue;
            }

            if let Some((loop_edges, orientations)) =
                self.find_loop_from_edge(start_edge, &mut visited_edges)
            {
                let area = self.calculate_loop_area(&loop_edges, &orientations);
                let bounds = self.calculate_loop_bounds(&loop_edges);
                let is_ccw = self.loop_is_ccw(&loop_edges, &orientations, area);
                loops.push(SketchLoop {
                    edges: loop_edges,
                    orientations,
                    is_ccw,
                    area: area.abs(),
                    bounds,
                });
            }
        }

        self.loops = loops;
        Ok(())
    }

    /// Walk from `start_edge` (traversed start→end) following oriented
    /// endpoint connectivity until the cursor returns to the walk's
    /// origin. Returns the edge sequence and the per-edge traversal
    /// direction, or `None` (with `visited` rolled back) on a dead end.
    fn find_loop_from_edge(
        &self,
        start_edge: usize,
        visited: &mut [bool],
    ) -> Option<(Vec<usize>, Vec<bool>)> {
        // Walk on JOIN ids (see `build_vertices`), not raw distances:
        // the walker and the dangling-end report read one join graph,
        // so a loop is "open" exactly where an end has no partner.
        let origin = self.join_of(start_edge, false);
        let mut cursor = self.join_of(start_edge, true);
        let mut path = vec![start_edge];
        let mut orientations = vec![true];
        visited[start_edge] = true;

        loop {
            if cursor == origin {
                return Some((path, orientations));
            }

            // Next unvisited edge incident to the cursor, traversed
            // away from it. Direction is decided by WHICH endpoint
            // touches the cursor — not by parity, not by the edge's
            // stored entity-relative `forward` flag.
            let mut next: Option<(usize, bool)> = None;
            for edge_idx in 0..self.edges.len() {
                if visited[edge_idx] {
                    continue;
                }
                if self.join_of(edge_idx, false) == cursor {
                    next = Some((edge_idx, true));
                    break;
                }
                if self.join_of(edge_idx, true) == cursor {
                    next = Some((edge_idx, false));
                    break;
                }
            }

            match next {
                Some((edge_idx, forward)) => {
                    visited[edge_idx] = true;
                    cursor = self.join_of(edge_idx, forward);
                    path.push(edge_idx);
                    orientations.push(forward);
                }
                None => {
                    for &edge in &path {
                        visited[edge] = false;
                    }
                    return None;
                }
            }

            if path.len() > self.edges.len() {
                for &edge in &path {
                    visited[edge] = false;
                }
                return None;
            }
        }
    }

    /// Calculate signed area of a loop from its ORIENTED traversal.
    ///
    /// Every edge contributes its chord to the shoelace sum in the
    /// direction the walk traversed it (`orientations[i]`); summing the
    /// stored start→end direction regardless of traversal produced a
    /// meaningless sign for any loop containing a reversed edge. Arc /
    /// spline chords incur a bounded sagitta error which is acceptable
    /// for the CCW classification this area drives; it is NOT a
    /// substitute for analytic area. A single-edge closed loop (full
    /// circle) has a zero chord sum — fall back to its bounding box to
    /// get a usable positive magnitude (sign irrelevant: region
    /// nesting is decided by containment, not winding).
    fn calculate_loop_area(&self, loop_edges: &[usize], orientations: &[bool]) -> f64 {
        let mut area = 0.0;
        for (k, &edge_idx) in loop_edges.iter().enumerate() {
            let edge = &self.edges[edge_idx];
            let forward = orientations.get(k).copied().unwrap_or(true);
            let (a, b) = if forward {
                (edge.start, edge.end)
            } else {
                (edge.end, edge.start)
            };
            area += (b.x - a.x) * (b.y + a.y) / 2.0;
        }
        if area.abs() < 1e-12 && loop_edges.len() == 1 {
            // Full circle: π·rx·ry from the bounds (= πr² for a circle).
            let (min, max) = self.calculate_loop_bounds(loop_edges);
            let rx = (max.x - min.x) / 2.0;
            let ry = (max.y - min.y) / 2.0;
            return std::f64::consts::PI * rx * ry;
        }
        area
    }

    /// Exact GEOMETRIC loop winding (`is_ccw`), tolerance-free.
    ///
    /// The polygon fed to the exact predicate is the walk's vertex
    /// sequence with each curved edge's `interior_hint` (arc midpoint /
    /// spline mid-parameter sample) threaded in between its endpoints —
    /// without the witnesses, an all-curved loop like a two-arc lens
    /// has a degenerate chord polygon (the chords cancel) and CANNOT be
    /// classified from vertices alone.
    ///
    /// History (SKETCH-DCM #45 follow-ups A): this method used to
    /// preserve a legacy trapezoid-sign convention — `calculate_loop_area`
    /// computes `Σ(b.x−a.x)(b.y+a.y)/2 = −shoelace`, whose POSITIVE sign
    /// is CLOCKWISE, and the old mapping (`Clockwise => true`) kept that
    /// inverted `area > 0.0` decision alive in a field NAMED `is_ccw`.
    /// The convention is now geometric truth; the trapezoid fallback for
    /// exactly-degenerate polygons is sign-corrected to match
    /// (`area < 0.0` == CCW under the trapezoid form).
    fn loop_is_ccw(&self, loop_edges: &[usize], orientations: &[bool], area: f64) -> bool {
        use crate::math::vector2::Vector2;
        use crate::math::{signed_area_2d, Orientation};
        let mut poly: Vec<Vector2> = Vec::with_capacity(loop_edges.len() * 2);
        for (k, &edge_idx) in loop_edges.iter().enumerate() {
            let edge = &self.edges[edge_idx];
            let forward = orientations.get(k).copied().unwrap_or(true);
            let p = if forward { edge.start } else { edge.end };
            poly.push(Vector2::new(p.x, p.y));
            // The witness lies ON the edge's point set, so it sits
            // between the edge's endpoints in either traversal
            // direction.
            if let Some(w) = edge.interior_hint {
                poly.push(Vector2::new(w.x, w.y));
            }
        }
        match signed_area_2d(&poly) {
            Orientation::CounterClockwise => true,
            Orientation::Clockwise => false,
            Orientation::Collinear => area < 0.0,
        }
    }

    /// Calculate bounding box of a loop
    fn calculate_loop_bounds(&self, loop_edges: &[usize]) -> (Point2d, Point2d) {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        for &edge_idx in loop_edges {
            let edge = &self.edges[edge_idx];

            min_x = min_x.min(edge.start.x).min(edge.end.x);
            min_y = min_y.min(edge.start.y).min(edge.end.y);
            max_x = max_x.max(edge.start.x).max(edge.end.x);
            max_y = max_y.max(edge.start.y).max(edge.end.y);
            if let Some((hmin, hmax)) = edge.bounds_hint {
                min_x = min_x.min(hmin.x);
                min_y = min_y.min(hmin.y);
                max_x = max_x.max(hmax.x);
                max_y = max_y.max(hmax.y);
            }
        }

        (Point2d::new(min_x, min_y), Point2d::new(max_x, max_y))
    }

    /// Find regions from loops
    fn find_regions(&mut self) -> Sketch2dResult<()> {
        if self.loops.is_empty() {
            return Ok(());
        }

        // Sort loops by area (largest first)
        let mut loop_indices: Vec<usize> = (0..self.loops.len()).collect();
        // NaN-safe: if either loop area is NaN treat them as equal so the
        // sort remains total and deterministic.
        loop_indices.sort_by(|&a, &b| {
            self.loops[b]
                .area
                .partial_cmp(&self.loops[a].area)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Containment-depth hierarchy. Winding (`is_ccw`) is NOT a
        // valid outer-vs-hole signal here: walk direction depends on
        // which edge seeded the walk, and a circle's single edge is
        // always parameterised CCW — so the previous winding-gated
        // builder silently dropped circle holes (and any outer loop a
        // walk happened to traverse clockwise). Mainstream-CAD model
        // instead: a loop contained by an EVEN number of other loops
        // is an outer boundary; its holes are the loops directly
        // inside it (depth exactly one greater). Mirrors the
        // api-server click-draft `detect_regions`, which is the
        // production-proven implementation of the same rule.
        //
        // Containment is decided on the loops' TRUE curves
        // (`point_in_loop`), never their chords: see [`EdgeCurve`] for the
        // bore-in-a-lobe defect the chord test caused. A containment the
        // geometry cannot decide is a typed refusal naming both loops --
        // never a guess that silently turns a hole into a region.
        let n = self.loops.len();
        let mut contains = vec![vec![false; n]; n];
        for (i, row) in contains.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                if i == j {
                    continue;
                }
                *cell = self.loop_contains_loop(i, j).ok_or_else(|| {
                    Sketch2dError::InvalidTopology {
                        reason: format!(
                            "cannot decide whether the loop of {} lies inside the loop of {}: \
                             its sample points read differently, or lie on the other loop's \
                             curve -- the loops touch or nearly touch; move one clear of the other",
                            self.loop_entity_names(j),
                            self.loop_entity_names(i)
                        ),
                    }
                })?;
            }
        }
        let mut depth = vec![0usize; n];
        for (i, d) in depth.iter_mut().enumerate() {
            *d = (0..n).filter(|&j| contains[j][i]).count();
        }

        let mut regions = Vec::new();
        for &i in &loop_indices {
            if depth[i] % 2 != 0 {
                continue; // odd depth = hole; attached to its parent below
            }
            let mut region = SketchRegion {
                outer_loop: i,
                inner_loops: Vec::new(),
                area: self.loops[i].area,
                depth: depth[i],
            };
            for &j in &loop_indices {
                if i != j && depth[j] == depth[i] + 1 && contains[i][j] {
                    region.inner_loops.push(j);
                    region.area -= self.loops[j].area;
                }
            }
            regions.push(region);
        }

        self.regions = regions;
        Ok(())
    }

    /// The sketch entities a loop is made of, for messages: `Line2d_…,
    /// Arc2d_…`.
    pub fn loop_entity_names(&self, loop_index: usize) -> String {
        self.loops
            .get(loop_index)
            .map(|lp| {
                let mut names: Vec<String> = Vec::new();
                for e in lp.edges.iter().filter_map(|&k| self.edges.get(k)) {
                    let name = e.entity.to_string();
                    // A rectangle / polyline contributes one edge per side.
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                names.join(", ")
            })
            .unwrap_or_else(|| format!("loop {loop_index}"))
    }

    /// Whether loop `i` contains loop `j` (`None`: undecidable).
    ///
    /// The detected loops do not cross or touch (the profile-contact check
    /// refuses that before any extrude or revolve), so every point of loop
    /// `j` has the same answer. Three points spread along loop `j` are read
    /// against loop `i`'s true curves and the majority decides: a point
    /// that happens to sit on one of loop `i`'s chord lines cannot flip the
    /// verdict. An axis-aligned bounds prune answers `false` first.
    fn loop_contains_loop(&self, i: usize, j: usize) -> Option<bool> {
        let loop_i = &self.loops[i];
        let loop_j = &self.loops[j];

        let (min_i, max_i) = loop_i.bounds;
        let (min_j, max_j) = loop_j.bounds;
        if min_j.x < min_i.x || max_j.x > max_i.x || min_j.y < min_i.y || max_j.y > max_i.y {
            return Some(false);
        }

        let (mut inside, mut outside) = (0usize, 0usize);
        for p in self.loop_sample_points(j) {
            match self.point_in_loop(i, p) {
                Some(true) => inside += 1,
                Some(false) => outside += 1,
                None => {}
            }
        }
        match inside.cmp(&outside) {
            std::cmp::Ordering::Greater => Some(true),
            std::cmp::Ordering::Less => Some(false),
            std::cmp::Ordering::Equal => None,
        }
    }

    /// Three points on loop `j`, spread along it (never its walk joins,
    /// never one point twice).
    fn loop_sample_points(&self, j: usize) -> Vec<Point2d> {
        let Some(lp) = self.loops.get(j) else {
            return Vec::new();
        };
        let n = lp.edges.len();
        const FRACTIONS: [f64; 3] = [0.293, 0.531, 0.779];
        (0..3)
            .filter_map(|k| {
                let edge = self.edges.get(*lp.edges.get(k * n / 3)?)?;
                // Several samples on one edge: spread them over the whole
                // edge; one sample per edge: its middle.
                let f = if n >= 3 { 0.5 } else { FRACTIONS[k] };
                Some(edge.curve.point_at(edge.start, edge.end, f))
            })
            .collect()
    }

    /// Whether `p` lies inside loop `i` by the even-odd rule, on the
    /// loop's TRUE curves (`None` when `p` lies on the loop, or inside a
    /// spline's flattening band, where no reading is a decision).
    ///
    /// The region bounded by a closed curve made of straight edges and
    /// arcs is the even-odd region of its chord polygon XOR, for each
    /// arc, the circular segment between that arc and its chord (the part
    /// of the arc's disc on the arc's side of the chord line): swapping a
    /// chord for its arc toggles exactly the points between the two. This
    /// holds for minor and major arcs, bulging out or in. A spline edge
    /// contributes its flattened polyline instead of its chord. Single-
    /// edge loops (circle, ellipse) are decided by their equations.
    fn point_in_loop(&self, i: usize, p: Point2d) -> Option<bool> {
        let lp = self.loops.get(i)?;
        if let [only] = lp.edges.as_slice() {
            let edge = self.edges.get(*only)?;
            match &edge.curve {
                EdgeCurve::Circle { center, radius } => {
                    let q = (p.x - center.x).powi(2) + (p.y - center.y).powi(2) - radius * radius;
                    return if q == 0.0 { None } else { Some(q < 0.0) };
                }
                EdgeCurve::Ellipse {
                    center,
                    semi_major,
                    semi_minor,
                    rotation,
                } => {
                    let (s, c) = rotation.sin_cos();
                    let (dx, dy) = (p.x - center.x, p.y - center.y);
                    let (x, y) = (dx * c + dy * s, -dx * s + dy * c);
                    let q = (x / semi_major).powi(2) + (y / semi_minor).powi(2) - 1.0;
                    return if q == 0.0 { None } else { Some(q < 0.0) };
                }
                _ => {}
            }
        }
        let mut inside = false;
        for edge in lp.edges.iter().filter_map(|&k| self.edges.get(k)) {
            match &edge.curve {
                EdgeCurve::Flattened { points, deviation } => {
                    for w in points.windows(2) {
                        if distance_to_segment(p, w[0], w[1]) <= 2.0 * deviation {
                            return None;
                        }
                        if ray_crosses_segment(p, w[0], w[1]) {
                            inside = !inside;
                        }
                    }
                    // A closed spline's polyline closes on itself; an open
                    // one ends where its chord would: nothing more to add.
                }
                EdgeCurve::Arc { center, radius, .. } => {
                    if ray_crosses_segment(p, edge.start, edge.end) {
                        inside = !inside;
                    }
                    let q = (p.x - center.x).powi(2) + (p.y - center.y).powi(2) - radius * radius;
                    if q > 0.0 {
                        continue; // outside the arc's disc: not in its segment
                    }
                    let mid = edge
                        .interior_hint
                        .unwrap_or_else(|| edge.curve.point_at(edge.start, edge.end, 0.5));
                    let (ax, ay) = (edge.end.x - edge.start.x, edge.end.y - edge.start.y);
                    let side_p = ax * (p.y - edge.start.y) - ay * (p.x - edge.start.x);
                    let side_m = ax * (mid.y - edge.start.y) - ay * (mid.x - edge.start.x);
                    if side_p == 0.0 || (q == 0.0 && side_p * side_m > 0.0) {
                        return None; // on the chord inside the disc, or on the arc
                    }
                    if side_p * side_m > 0.0 {
                        inside = !inside;
                    }
                }
                EdgeCurve::Circle { center, radius } => {
                    // A full circle inside a multi-edge walk does not occur
                    // (it closes on itself); read it as its own region.
                    let q = (p.x - center.x).powi(2) + (p.y - center.y).powi(2) - radius * radius;
                    if q == 0.0 {
                        return None;
                    }
                    if q < 0.0 {
                        inside = !inside;
                    }
                }
                EdgeCurve::Straight | EdgeCurve::Ellipse { .. } => {
                    if ray_crosses_segment(p, edge.start, edge.end) {
                        inside = !inside;
                    }
                }
            }
        }
        Some(inside)
    }

    /// Classify the profile type
    fn classify_profile(&mut self) {
        let closed_count = self.loops.len();
        let open_count = self.edges.len() - self.loops.iter().map(|l| l.edges.len()).sum::<usize>();

        self.profile_type = if closed_count == 0 && open_count == 0 {
            // Empty sketch: no edges, no loops. Treat as trivially valid
            // (no profile to classify); callers that need a region can
            // short-circuit on an empty sketch.
            ProfileType::Simple
        } else if closed_count == 0 && open_count > 0 {
            ProfileType::Open
        } else if closed_count == 1 && open_count == 0 {
            ProfileType::Simple
        } else if closed_count > 1 && open_count == 0 {
            if self.regions.iter().any(|r| !r.inner_loops.is_empty()) {
                ProfileType::Nested
            } else {
                ProfileType::Disjoint
            }
        } else {
            ProfileType::Mixed
        };
    }

    /// Check for topology issues
    ///
    /// A GAP is reported between two dangling ends (joins of degree 1)
    /// that are each other's nearest dangling end: the place the profile
    /// was evidently meant to close and does not, named by both curves,
    /// both points and the distance. Crossings, T-contacts and overlaps
    /// are decided exactly by the profile-contact check
    /// (`profile_contacts`), which every extrude/revolve runs first.
    fn check_issues(&mut self, _tolerance: &Tolerance2d) {
        // Dangling ends: (join, edge, which end).
        let dangling: Vec<(usize, usize, bool)> = self
            .edge_joins
            .iter()
            .enumerate()
            .flat_map(|(edge_idx, joins)| [(joins[0], edge_idx, false), (joins[1], edge_idx, true)])
            .filter(|(join, _, _)| self.join_degree.get(*join) == Some(&1))
            .collect();
        let nearest = |k: usize| -> Option<(usize, f64)> {
            let pk = self.join_positions[dangling[k].0];
            dangling
                .iter()
                .enumerate()
                .filter(|(m, d)| *m != k && d.0 != dangling[k].0)
                .map(|(m, d)| (m, pk.distance_to(&self.join_positions[d.0])))
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        };
        for k in 0..dangling.len() {
            let Some((m, distance)) = nearest(k) else {
                continue;
            };
            // Each mutual-nearest pair once.
            if m < k || nearest(m).map(|(back, _)| back) != Some(k) {
                continue;
            }
            let (jk, ek, _) = dangling[k];
            let (jm, em, _) = dangling[m];
            self.issues.push(TopologyIssue::Gap {
                entity1: self.edges[ek].entity,
                entity2: self.edges[em].entity,
                distance,
                points: [self.join_positions[jk], self.join_positions[jm]],
            });
        }
    }

    /// Get all loops
    pub fn loops(&self) -> &[SketchLoop] {
        &self.loops
    }

    /// All directed edges in the topology graph. `SketchLoop::edges`
    /// holds indices into this slice; consumers that materialise loop
    /// geometry (e.g. the api-server's csketch→solid bridge) walk the
    /// loop and resolve each index here to reach the entity reference,
    /// orientation, and parameter range.
    pub fn edges(&self) -> &[TopologyEdge] {
        &self.edges
    }

    /// Get all regions
    pub fn regions(&self) -> &[SketchRegion] {
        &self.regions
    }

    /// Get profile type
    pub fn profile_type(&self) -> ProfileType {
        self.profile_type
    }

    /// Get topology issues
    pub fn issues(&self) -> &[TopologyIssue] {
        &self.issues
    }

    /// Return the positions of every dangling vertex (degree-1 node).
    ///
    /// In an open profile each connected component terminates at a
    /// vertex incident to exactly one edge. These are the points the
    /// validator surfaces to the user as "fix the gap here". Vertices
    /// with degree ≥ 2 either lie on a closed loop or at an interior
    /// junction and are excluded.
    pub fn open_endpoints(&self) -> Vec<Point2d> {
        // Join order (= sweep order), so the report is deterministic.
        self.join_degree
            .iter()
            .enumerate()
            .filter(|(_, &d)| d == 1)
            .map(|(j, _)| self.join_positions[j])
            .collect()
    }

    /// Check if topology forms valid profiles for extrusion
    pub fn is_valid_for_extrusion(&self) -> bool {
        matches!(
            self.profile_type,
            ProfileType::Simple | ProfileType::Nested | ProfileType::Disjoint
        ) && self.issues.is_empty()
    }

    /// Every closed loop of the sketch and the boundary it became: the
    /// outline of a region, or a hole of one. Nothing is dropped without a
    /// word: a loop that is not exactly one region's outline or one
    /// region's hole is refused by name (the extrude and revolve profile
    /// extraction call this first).
    pub fn loop_ledger(&self) -> Sketch2dResult<Vec<LoopUse>> {
        let mut uses: Vec<Vec<(LoopRole, usize)>> = vec![Vec::new(); self.loops.len()];
        for (k, region) in self.regions.iter().enumerate() {
            if let Some(u) = uses.get_mut(region.outer_loop) {
                u.push((LoopRole::Outline, k));
            }
            for &h in &region.inner_loops {
                if let Some(u) = uses.get_mut(h) {
                    u.push((LoopRole::Hole, k));
                }
            }
        }
        let mut ledger = Vec::with_capacity(uses.len());
        for (i, u) in uses.iter().enumerate() {
            match u.as_slice() {
                [(role, region)] => ledger.push(LoopUse {
                    loop_index: i,
                    entities: self.loop_entity_names(i),
                    role: *role,
                    region: *region,
                    depth: self.regions.get(*region).map_or(0, |r| r.depth)
                        + usize::from(*role == LoopRole::Hole),
                }),
                [] => {
                    return Err(Sketch2dError::InvalidTopology {
                        reason: format!(
                            "the closed loop of {} is neither the outline of a region nor a hole \
                             of one: it would be dropped from the solid",
                            self.loop_entity_names(i)
                        ),
                    })
                }
                many => {
                    return Err(Sketch2dError::InvalidTopology {
                        reason: format!(
                            "the closed loop of {} bounds {} regions at once: {:?}",
                            self.loop_entity_names(i),
                            many.len(),
                            many
                        ),
                    })
                }
            }
        }
        Ok(ledger)
    }

    /// Get outer profiles (for extrusion/revolution)
    pub fn get_outer_profiles(&self) -> Vec<&SketchLoop> {
        self.regions
            .iter()
            .map(|r| &self.loops[r.outer_loop])
            .collect()
    }
}

/// What became of one closed loop of a sketch in its profile
/// ([`SketchTopology::loop_ledger`]).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LoopUse {
    /// Index into [`SketchTopology::loops`].
    pub loop_index: usize,
    /// The sketch entities the loop is made of.
    pub entities: String,
    /// The boundary it became.
    pub role: LoopRole,
    /// Index into [`SketchTopology::regions`] of the region it bounds.
    pub region: usize,
    /// How many other loops enclose it.
    pub depth: usize,
}

/// The boundary a sketch loop became.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopRole {
    /// The outer boundary of a region (material inside).
    Outline,
    /// A hole of a region (no material inside).
    Hole,
}

/// Profile extraction for 3D operations
pub struct ProfileExtractor;

impl ProfileExtractor {
    /// Extract profiles suitable for extrusion
    pub fn extract_for_extrusion(
        topology: &SketchTopology,
    ) -> Sketch2dResult<Vec<ExtrusionProfile>> {
        if !topology.is_valid_for_extrusion() {
            return Err(Sketch2dError::InvalidTopology {
                reason: "Sketch topology is not valid for extrusion".to_string(),
            });
        }
        // Every closed loop accounted for, or a refusal naming it.
        topology.loop_ledger()?;

        let mut profiles = Vec::new();

        for region in &topology.regions {
            let outer_loop = &topology.loops[region.outer_loop];
            let inner_loops: Vec<_> = region
                .inner_loops
                .iter()
                .map(|&i| &topology.loops[i])
                .collect();

            profiles.push(ExtrusionProfile {
                outer_boundary: outer_loop.clone(),
                holes: inner_loops.into_iter().cloned().collect(),
                area: region.area,
            });
        }

        Ok(profiles)
    }

    /// Extract profiles suitable for revolution
    pub fn extract_for_revolution(
        topology: &SketchTopology,
        axis_origin: &Point2d,
        axis_direction: &Vector2d,
    ) -> Sketch2dResult<Vec<RevolutionProfile>> {
        let profiles = Self::extract_for_extrusion(topology)?;

        // Check that profiles don't cross the axis
        for profile in &profiles {
            for edge_idx in &profile.outer_boundary.edges {
                let edge = &topology.edges[*edge_idx];

                // Check if the edge -- its true curve, not its chord: an
                // arc can bulge across the axis between two ends on one
                // side -- crosses the axis.
                if Self::edge_crosses_line(edge, axis_origin, axis_direction) {
                    return Err(Sketch2dError::InvalidTopology {
                        reason: "Profile crosses revolution axis".to_string(),
                    });
                }
            }
        }

        // Convert to revolution profiles
        Ok(profiles
            .into_iter()
            .map(|p| RevolutionProfile {
                profile: p,
                axis_origin: *axis_origin,
                axis_direction: *axis_direction,
            })
            .collect())
    }

    /// Whether the edge's true curve has points strictly on both sides of
    /// the line through `line_origin` along `line_dir`.
    fn edge_crosses_line(edge: &TopologyEdge, line_origin: &Point2d, line_dir: &Vector2d) -> bool {
        // Signed (unnormalised) distance from the line.
        let side =
            |p: &Point2d| line_dir.cross(&Vector2d::new(p.x - line_origin.x, p.y - line_origin.y));
        let (lo, hi) = match &edge.curve {
            EdgeCurve::Straight => {
                return Self::segment_crosses_line(&edge.start, &edge.end, line_origin, line_dir)
            }
            EdgeCurve::Arc {
                center,
                radius,
                start_angle,
                sweep,
            } => {
                let (a, b) = (side(&edge.start), side(&edge.end));
                let (mut lo, mut hi) = (a.min(b), a.max(b));
                // side(θ) = side(center) + r·|d|·sin(θ − φ): extremes at
                // φ ± π/2, where they lie on the arc.
                let phi = line_dir.y.atan2(line_dir.x);
                let on_arc = |theta: f64| {
                    let tau = std::f64::consts::TAU;
                    let off = if *sweep >= 0.0 {
                        (theta - start_angle).rem_euclid(tau)
                    } else {
                        (start_angle - theta).rem_euclid(tau)
                    };
                    off <= sweep.abs()
                };
                let mag = radius * (line_dir.x.hypot(line_dir.y));
                let sc = side(center);
                if on_arc(phi + std::f64::consts::FRAC_PI_2) {
                    hi = hi.max(sc + mag);
                }
                if on_arc(phi - std::f64::consts::FRAC_PI_2) {
                    lo = lo.min(sc - mag);
                }
                (lo, hi)
            }
            EdgeCurve::Circle { center, radius } => {
                let (sc, mag) = (side(center), radius * line_dir.x.hypot(line_dir.y));
                (sc - mag, sc + mag)
            }
            EdgeCurve::Ellipse {
                center,
                semi_major,
                semi_minor,
                rotation,
            } => {
                let (sn, cs) = rotation.sin_cos();
                let along_major = line_dir.cross(&Vector2d::new(cs, sn)) * semi_major;
                let along_minor = line_dir.cross(&Vector2d::new(-sn, cs)) * semi_minor;
                let (sc, mag) = (side(center), along_major.hypot(along_minor));
                (sc - mag, sc + mag)
            }
            EdgeCurve::Flattened { points, .. } => points
                .iter()
                .map(|p| side(p))
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v), hi.max(v))
                }),
        };
        lo < 0.0 && hi > 0.0
    }

    /// Check if line segment crosses a line
    fn segment_crosses_line(
        p1: &Point2d,
        p2: &Point2d,
        line_origin: &Point2d,
        line_dir: &Vector2d,
    ) -> bool {
        // Calculate which side of the line each point is on
        let v1 = Vector2d::new(p1.x - line_origin.x, p1.y - line_origin.y);
        let v2 = Vector2d::new(p2.x - line_origin.x, p2.y - line_origin.y);

        let cross1 = line_dir.cross(&v1);
        let cross2 = line_dir.cross(&v2);

        // If signs differ, segment crosses line
        cross1 * cross2 < 0.0
    }
}

/// One typed edge of an analytic profile loop, in plane-local (u, v)
/// coordinates, oriented in LOOP-WALK order (traversal is baked in:
/// a reversed walk swaps a line's endpoints and flips an arc's angles
/// and winding, so consumers never re-consult the walk flags).
///
/// This is the SKETCH-DCM #45 Slice 5 (spec §3.3 "Phase D") boundary
/// type: it keeps the entity-level geometry the topology walker used
/// to discard at the chord-sampling boundary, so downstream face
/// construction can carry TRUE circular edges instead of a 64-gon.
/// The serde shape (`{"kind": "line" | "arc" | "circle", …}`) is the
/// wire format the `sketch_extrude` timeline event records — replay
/// rebuilds the identical analytic solid from it.
///
/// Angles follow the sketch convention: radians from the plane's +u
/// axis toward +v. `ccw: true` sweeps `start_angle → end_angle`
/// counter-clockwise (about +normal = u × v); `false` sweeps
/// clockwise. A full circle is its own single-edge closed loop.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileEdge {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        center: [f64; 2],
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        ccw: bool,
    },
    Circle {
        center: [f64; 2],
        radius: f64,
    },
    /// Exact NURBS/B-spline boundary edge (SKETCH-DCM #45 Slice 7 —
    /// spline profiles stop chord-sampling). Loop-walk orientation is
    /// baked in like every other variant: a reversed walk reverses the
    /// control points (and weights) and mirrors the knot vector
    /// (`k'ᵢ = k_first + k_last − k_{n−1−i}` — the standard reversal,
    /// Piegl & Tiller §5.2). `weights: None` = non-rational B-spline.
    Nurbs {
        degree: usize,
        control_points: Vec<[f64; 2]>,
        weights: Option<Vec<f64>>,
        knots: Vec<f64>,
    },
}

/// Verdict of [`ProfileExtractor::analytic_loop_edges`]: either the
/// loop's full typed-edge list, or an HONEST refusal naming the first
/// entity whose exact geometry is not analytically lifted yet
/// (splines and ellipses this slice). Callers use the refusal as the
/// fallback signal to keep chord-sampling that loop — a sampled
/// polygon is never silently labeled analytic.
#[derive(Debug, Clone, PartialEq)]
pub enum AnalyticLoop {
    /// Every edge of the loop expressed exactly.
    Edges(Vec<ProfileEdge>),
    /// The loop contains an entity kind with no analytic lift.
    Unsupported {
        entity: EntityRef,
        edge_type: EdgeType,
    },
}

impl ProfileExtractor {
    /// Express a topology loop as typed analytic edges (SKETCH-DCM #45
    /// Slice 5, spec §3.3).
    ///
    /// Mirrors the walk semantics of the api-server's polygon
    /// materialiser (`sample_topology_loop`): edges are emitted in loop
    /// order with the per-edge traversal direction applied, so
    /// concatenating them yields the closed boundary. Geometry comes
    /// from the SKETCH ENTITIES (exact stored centers/radii/angles),
    /// not from re-fitting samples.
    ///
    /// Coverage audit (every entity kind the walker can put in a loop):
    /// line segments, rectangle sides and polyline segments → `Line`;
    /// arcs → `Arc`; circles → `Circle`; splines → `Nurbs` (exact
    /// stored control points / weights / knots — SKETCH-DCM #45
    /// Slice 7); ellipses → `Nurbs` (EXACT rational quadratic, the
    /// affine image of the unit-circle 9-point net — SKETCH-DCM #45
    /// follow-ups B item 1). Every walker edge kind now lifts exactly;
    /// [`AnalyticLoop::Unsupported`] remains the honest verdict for
    /// any future kind without a lift. Hard errors are reserved for
    /// structural corruption (a loop referencing a missing edge or
    /// entity).
    pub fn analytic_loop_edges(
        sketch: &super::Sketch,
        topology: &SketchTopology,
        sketch_loop: &SketchLoop,
    ) -> Sketch2dResult<AnalyticLoop> {
        let edges = topology.edges();
        let mut out = Vec::with_capacity(sketch_loop.edges.len());
        for (k, &edge_idx) in sketch_loop.edges.iter().enumerate() {
            // Walk orientation from the topology loop (NOT the edge's
            // entity-relative `forward` flag): the loop walker may
            // traverse any edge end→start, and emitting it un-reversed
            // would fold the boundary back on itself.
            let walk_forward = sketch_loop.orientations.get(k).copied().unwrap_or(true);
            let edge = edges
                .get(edge_idx)
                .ok_or_else(|| Sketch2dError::InvalidTopology {
                    reason: format!("loop references missing topology edge {edge_idx}"),
                })?;
            match (&edge.edge_type, &edge.entity) {
                (EdgeType::Line, _) | (EdgeType::PolylineSegment(_), _) => {
                    let (s, e) = if walk_forward {
                        (edge.start, edge.end)
                    } else {
                        (edge.end, edge.start)
                    };
                    out.push(ProfileEdge::Line {
                        start: [s.x, s.y],
                        end: [e.x, e.y],
                    });
                }
                (EdgeType::Arc, EntityRef::Arc(arc_id)) => {
                    let entry =
                        sketch
                            .arcs()
                            .get(arc_id)
                            .ok_or_else(|| Sketch2dError::EntityNotFound {
                                entity_type: "Arc".to_string(),
                                id: arc_id.to_string(),
                            })?;
                    let arc = entry.value().arc;
                    // Reversed traversal swaps the angles AND flips the
                    // winding — the geometric point set is identical,
                    // only the walk direction changes.
                    let (start_angle, end_angle, ccw) = if walk_forward {
                        (arc.start_angle, arc.end_angle, arc.ccw)
                    } else {
                        (arc.end_angle, arc.start_angle, !arc.ccw)
                    };
                    out.push(ProfileEdge::Arc {
                        center: [arc.center.x, arc.center.y],
                        radius: arc.radius,
                        start_angle,
                        end_angle,
                        ccw,
                    });
                }
                (EdgeType::Circle, EntityRef::Circle(circle_id)) => {
                    let entry = sketch.circles().get(circle_id).ok_or_else(|| {
                        Sketch2dError::EntityNotFound {
                            entity_type: "Circle".to_string(),
                            id: circle_id.to_string(),
                        }
                    })?;
                    let circle = entry.value().circle;
                    // A circle is a closed point set — traversal
                    // direction does not change it. The kernel curve is
                    // parameterised CCW about +normal, matching the
                    // proven click-draft analytic-circle path.
                    out.push(ProfileEdge::Circle {
                        center: [circle.center.x, circle.center.y],
                        radius: circle.radius,
                    });
                }
                (EdgeType::Spline, EntityRef::Spline(spline_id)) => {
                    // Exact NURBS lift (SKETCH-DCM #45 Slice 7): the
                    // stored control points / weights / knots ARE the
                    // edge — no chord fit. Reversed traversal reverses
                    // control points (and weights) and mirrors the
                    // knot vector, which parameterises the identical
                    // point set in the opposite direction.
                    let entry = sketch.splines().get(spline_id).ok_or_else(|| {
                        Sketch2dError::EntityNotFound {
                            entity_type: "Spline".to_string(),
                            id: spline_id.to_string(),
                        }
                    })?;
                    let (degree, mut cps, mut weights, mut knots) = match &entry.value().spline {
                        crate::sketch2d::Spline2d::BSpline(bs) => (
                            bs.degree,
                            bs.control_points
                                .iter()
                                .map(|p| [p.x, p.y])
                                .collect::<Vec<_>>(),
                            None,
                            bs.knots.clone(),
                        ),
                        crate::sketch2d::Spline2d::Nurbs(nurbs) => (
                            nurbs.degree,
                            nurbs
                                .control_points
                                .iter()
                                .map(|p| [p.x, p.y])
                                .collect::<Vec<_>>(),
                            Some(nurbs.weights.clone()),
                            nurbs.knots.clone(),
                        ),
                    };
                    if !walk_forward {
                        cps.reverse();
                        if let Some(w) = weights.as_mut() {
                            w.reverse();
                        }
                        let (first, last) = match (knots.first(), knots.last()) {
                            (Some(f), Some(l)) => (*f, *l),
                            _ => {
                                return Err(Sketch2dError::InvalidTopology {
                                    reason: format!("spline {spline_id} has an empty knot vector"),
                                })
                            }
                        };
                        let mirrored: Vec<f64> =
                            knots.iter().rev().map(|k| first + last - k).collect();
                        knots = mirrored;
                    }
                    out.push(ProfileEdge::Nurbs {
                        degree,
                        control_points: cps,
                        weights,
                        knots,
                    });
                }
                (EdgeType::Ellipse, EntityRef::Ellipse(ellipse_id)) => {
                    // EXACT rational-quadratic ellipse lift (SKETCH-DCM
                    // #45 follow-ups B, item 1): the ellipse is the
                    // affine image of the unit circle, and the unit
                    // circle IS a degree-2 rational NURBS — the
                    // canonical 9-control-point net with mid-weights
                    // √2/2 and knots [0,0,0,¼,¼,½,½,¾,¾,1,1,1]
                    // (Piegl & Tiller §7.5; same construction as the
                    // exactness-tested `primitives::curve::Ellipse::
                    // to_nurbs`). Affine maps preserve NURBS with
                    // UNCHANGED weights/knots, so mapping the net
                    // through center + R(rotation)·diag(a, b) yields
                    // the ellipse EXACTLY — no chord fit, no 64-gon.
                    // Parameterised CCW from the +major-axis point,
                    // matching `Ellipse2d::evaluate`'s orientation.
                    let entry = sketch.ellipses().get(ellipse_id).ok_or_else(|| {
                        Sketch2dError::EntityNotFound {
                            entity_type: "Ellipse".to_string(),
                            id: ellipse_id.to_string(),
                        }
                    })?;
                    let ellipse = entry.value().ellipse;
                    let (a, b) = (ellipse.semi_major, ellipse.semi_minor);
                    let (sin_r, cos_r) = ellipse.rotation.sin_cos();
                    let map = |x: f64, y: f64| -> [f64; 2] {
                        let (ex, ey) = (a * x, b * y);
                        [
                            ellipse.center.x + ex * cos_r - ey * sin_r,
                            ellipse.center.y + ex * sin_r + ey * cos_r,
                        ]
                    };
                    let unit_net: [(f64, f64); 9] = [
                        (1.0, 0.0),
                        (1.0, 1.0),
                        (0.0, 1.0),
                        (-1.0, 1.0),
                        (-1.0, 0.0),
                        (-1.0, -1.0),
                        (0.0, -1.0),
                        (1.0, -1.0),
                        (1.0, 0.0),
                    ];
                    let mut cps: Vec<[f64; 2]> = unit_net.iter().map(|&(x, y)| map(x, y)).collect();
                    const W: f64 = std::f64::consts::FRAC_1_SQRT_2;
                    let mut weights = vec![1.0, W, 1.0, W, 1.0, W, 1.0, W, 1.0];
                    let mut knots = vec![
                        0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
                    ];
                    // Single-edge closed loops always walk forward, but
                    // mirror the spline arm's reversal handling so the
                    // baked-orientation contract holds unconditionally.
                    if !walk_forward {
                        cps.reverse();
                        weights.reverse();
                        knots = knots.iter().rev().map(|k| 1.0 - k).collect();
                    }
                    out.push(ProfileEdge::Nurbs {
                        degree: 2,
                        control_points: cps,
                        weights: Some(weights),
                        knots,
                    });
                }
                (edge_type, entity) => {
                    return Ok(AnalyticLoop::Unsupported {
                        entity: *entity,
                        edge_type: *edge_type,
                    });
                }
            }
        }
        let entities: Vec<EntityRef> = sketch_loop
            .edges
            .iter()
            .filter_map(|&i| edges.get(i).map(|e| e.entity))
            .collect();
        weld_loop_joins(&mut out, &entities)?;
        Ok(AnalyticLoop::Edges(out))
    }
}

/// Distance below which two materialised edge ends are already one point
/// for the kernel: two orders under its 1e-6 mm vertex weld.
const WELD_EXACT: f64 = 1e-7;

/// Start and end of a loop-ordered profile edge (`None` for a full
/// circle, which joins nothing).
pub(crate) fn profile_edge_ends(e: &ProfileEdge) -> Option<([f64; 2], [f64; 2])> {
    match e {
        ProfileEdge::Line { start, end } => Some((*start, *end)),
        ProfileEdge::Arc {
            center,
            radius,
            start_angle,
            end_angle,
            ..
        } => Some((
            [
                center[0] + radius * start_angle.cos(),
                center[1] + radius * start_angle.sin(),
            ],
            [
                center[0] + radius * end_angle.cos(),
                center[1] + radius * end_angle.sin(),
            ],
        )),
        ProfileEdge::Nurbs { control_points, .. } => {
            // Clamped knot vectors (every sketch spline and the ellipse
            // net): the curve interpolates its end control points.
            match (control_points.first(), control_points.last()) {
                (Some(s), Some(e)) => Some((*s, *e)),
                _ => None,
            }
        }
        ProfileEdge::Circle { .. } => None,
    }
}

/// Weld every join of a materialised loop to ONE exact point.
///
/// The topology walk accepted each join because the two ends lie within
/// [`SKETCH_JOIN_TOLERANCE`]; the solid must not inherit the gap, or the
/// two ends become two kernel vertices and the loop never closes. The
/// straight side of a join moves onto the curved side's end (a line has
/// no shape to lose; an arc's end is fixed by its centre, radius and
/// angle); failing that, a spline's end control point moves (a clamped
/// spline passes through it). Between two arcs the second arc's angle is re-aimed at the
/// first one's end; if the ends still differ (their circles miss each
/// other there) the join cannot be welded exactly, and the loop is
/// refused naming both curves and the gap. Nothing moves further than
/// twice the join tolerance.
fn weld_loop_joins(out: &mut [ProfileEdge], entities: &[EntityRef]) -> Sketch2dResult<()> {
    let n = out.len();
    if n < 2 {
        return Ok(());
    }
    let dist = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    for k in 0..n {
        let next = (k + 1) % n;
        let (Some((_, a_end)), Some((b_start, _))) =
            (profile_edge_ends(&out[k]), profile_edge_ends(&out[next]))
        else {
            continue;
        };
        let gap = dist(a_end, b_start);
        if gap <= WELD_EXACT {
            continue;
        }
        if let ProfileEdge::Line { start, .. } = &mut out[next] {
            *start = a_end;
            continue;
        }
        if let ProfileEdge::Line { end, .. } = &mut out[k] {
            *end = b_start;
            continue;
        }
        // A clamped spline passes through its end control points
        // (`profile_edge_ends`), so moving that point onto the other
        // curve's end welds the join exactly.
        if let ProfileEdge::Nurbs { control_points, .. } = &mut out[next] {
            if let Some(first) = control_points.first_mut() {
                *first = a_end;
                continue;
            }
        }
        if let ProfileEdge::Nurbs { control_points, .. } = &mut out[k] {
            if let Some(last) = control_points.last_mut() {
                *last = b_start;
                continue;
            }
        }
        if let ProfileEdge::Arc {
            center,
            start_angle,
            ..
        } = &mut out[next]
        {
            *start_angle = (a_end[1] - center[1]).atan2(a_end[0] - center[0]);
        } else if let ProfileEdge::Arc {
            center, end_angle, ..
        } = &mut out[k]
        {
            *end_angle = (b_start[1] - center[1]).atan2(b_start[0] - center[0]);
        }
        let residual = match (profile_edge_ends(&out[k]), profile_edge_ends(&out[next])) {
            (Some((_, a)), Some((b, _))) => dist(a, b),
            _ => gap,
        };
        if residual > WELD_EXACT {
            let name = |i: usize| {
                entities
                    .get(i)
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| format!("edge {i}"))
            };
            return Err(Sketch2dError::InvalidTopology {
                reason: format!(
                    "{} ends at ({:.6}, {:.6}) and {} starts at ({:.6}, {:.6}): {:.3e} mm apart, \
                     inside the join tolerance, but both are arcs whose circles miss each \
                     other there, so the join cannot be welded exactly — make them meet (a Coincident constraint and \
                     a solve, or an arc drawn between the two shared end points)",
                    name(k),
                    a_end[0],
                    a_end[1],
                    name(next),
                    b_start[0],
                    b_start[1],
                    residual
                ),
            });
        }
    }
    Ok(())
}

/// Profile ready for extrusion
#[derive(Debug, Clone)]
pub struct ExtrusionProfile {
    /// Outer boundary loop
    pub outer_boundary: SketchLoop,
    /// Interior holes
    pub holes: Vec<SketchLoop>,
    /// Total area
    pub area: f64,
}

/// Profile ready for revolution
#[derive(Debug, Clone)]
pub struct RevolutionProfile {
    /// The profile to revolve
    pub profile: ExtrusionProfile,
    /// Revolution axis origin
    pub axis_origin: Point2d,
    /// Revolution axis direction
    pub axis_direction: Vector2d,
}

#[cfg(test)]
mod tests {
    //! First-ever tests for the topology walker. The module shipped
    //! untested and its loop walk was broken on every normal profile
    //! (parity-based cursor flipping — see `find_loops` docs); these
    //! pin the rewritten oriented walk + containment-depth regions.
    use super::*;
    use crate::sketch2d::{Sketch, SketchAnchor, Tolerance2d};

    fn analyze(sketch: &Sketch) -> SketchTopology {
        SketchTopology::analyze(sketch, &Tolerance2d::default())
            .expect("topology analysis must succeed on valid sketches")
    }

    fn sketch() -> Sketch {
        Sketch::new("t".to_string(), SketchAnchor::xy())
    }

    #[test]
    fn closed_polyline_forms_one_loop_and_region() {
        let s = sketch();
        s.add_polyline(
            vec![
                Point2d::new(0.0, 0.0),
                Point2d::new(80.0, 0.0),
                Point2d::new(80.0, 50.0),
                Point2d::new(0.0, 50.0),
            ],
            true,
        )
        .expect("closed polyline must construct");
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 1, "one closed loop expected");
        assert_eq!(topo.regions().len(), 1, "one region expected");
        assert!(
            (topo.loops()[0].area - 4000.0).abs() < 1e-9,
            "80x50 loop area, got {}",
            topo.loops()[0].area
        );
        assert_eq!(topo.profile_type(), ProfileType::Simple);
        assert!(topo.is_valid_for_extrusion());
    }

    #[test]
    fn polyline_with_circle_hole_is_one_region_one_hole() {
        let s = sketch();
        s.add_polyline(
            vec![
                Point2d::new(0.0, 0.0),
                Point2d::new(80.0, 0.0),
                Point2d::new(80.0, 50.0),
                Point2d::new(0.0, 50.0),
            ],
            true,
        )
        .expect("closed polyline must construct");
        s.add_circle(Point2d::new(25.0, 25.0), 6.0)
            .expect("circle must construct");
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 2, "outer + circle loops");
        assert_eq!(topo.regions().len(), 1, "circle nests as a hole");
        assert_eq!(topo.regions()[0].inner_loops.len(), 1);
        assert!(topo.is_valid_for_extrusion());
    }

    /// Regression #41: a sparse 4-corner keyway notch used as a HOLE inside a
    /// round disc must nest as an inner loop and its area must be SUBTRACTED
    /// from the region — the eval saw the region collapse to the bare outer
    /// area (π·10²) as if the notch were dropped. Densifying the notch walls
    /// must not change the answer. Both configurations are asserted here so the
    /// containment/nesting path stays honest for sparse re-entrant holes.
    #[test]
    fn sparse_keyway_notch_nests_as_a_hole_and_subtracts_its_area() {
        // keyway rectangle: x∈[-1.5,1.5], y∈[4.77,6.4] ⟹ area = 3·1.63 = 4.89.
        let keyway_area = 3.0 * (6.4 - 4.77);
        let expect = std::f64::consts::PI * 100.0 - keyway_area;
        for (label, extra) in [("sparse", 0usize), ("dense", 4usize)] {
            let s = sketch();
            s.add_circle(Point2d::new(0.0, 0.0), 10.0).expect("gear");
            let base = [
                Point2d::new(1.5, 4.77),
                Point2d::new(1.5, 6.4),
                Point2d::new(-1.5, 6.4),
                Point2d::new(-1.5, 4.77),
            ];
            let mut pts = Vec::new();
            for i in 0..4 {
                let a = base[i];
                let b = base[(i + 1) % 4];
                for j in 0..=extra {
                    let t = j as f64 / (extra as f64 + 1.0);
                    pts.push(Point2d::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
                }
            }
            s.add_polyline(pts, true).expect("keyway polyline");
            let topo = analyze(&s);
            assert_eq!(topo.regions().len(), 1, "{label}: one region (disc)");
            let region = &topo.regions()[0];
            assert_eq!(
                region.inner_loops.len(),
                1,
                "{label}: keyway must nest as a hole, not become a second region"
            );
            // Circle area uses the bounds fallback (exact π r²), so the region
            // area is exactly π·100 − keyway; tolerate only f64 noise.
            assert!(
                (region.area - expect).abs() < 1e-6,
                "{label}: region area {} != {expect} (keyway hole not subtracted)",
                region.area
            );
        }
    }

    #[test]
    fn four_head_to_tail_lines_form_a_loop() {
        let s = sketch();
        let p = [
            Point2d::new(0.0, 0.0),
            Point2d::new(10.0, 0.0),
            Point2d::new(10.0, 10.0),
            Point2d::new(0.0, 10.0),
        ];
        let ids: Vec<_> = p.iter().map(|q| s.add_point(*q)).collect();
        for i in 0..4 {
            s.add_line(ids[i], ids[(i + 1) % 4])
                .expect("line between distinct points must construct");
        }
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 1);
        assert!(topo.is_valid_for_extrusion());
    }

    #[test]
    fn lone_circle_is_a_closed_simple_profile() {
        let s = sketch();
        s.add_circle(Point2d::new(0.0, 0.0), 5.0)
            .expect("circle must construct");
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 1, "circle is a single-edge loop");
        assert_eq!(topo.regions().len(), 1);
        assert!(topo.is_valid_for_extrusion());
        let area = topo.loops()[0].area;
        assert!(
            (area - std::f64::consts::PI * 25.0).abs() < 1e-6,
            "pi r^2 from bounds fallback, got {area}"
        );
    }

    #[test]
    fn open_chain_is_not_extrudable_and_names_its_endpoints() {
        let s = sketch();
        let a = s.add_point(Point2d::new(0.0, 0.0));
        let b = s.add_point(Point2d::new(10.0, 0.0));
        let c = s.add_point(Point2d::new(10.0, 10.0));
        s.add_line(a, b).expect("line ab");
        s.add_line(b, c).expect("line bc");
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 0);
        assert_eq!(topo.profile_type(), ProfileType::Open);
        assert!(!topo.is_valid_for_extrusion());
        assert_eq!(topo.open_endpoints().len(), 2, "two dangling endpoints");
    }

    #[test]
    fn reversed_edge_direction_still_walks_the_loop() {
        // Two of the four lines are added "backwards" (end->start
        // relative to the walk) — the oriented walker must consume
        // them with orientation=false rather than dead-ending, and the
        // orientations vector must say so.
        let s = sketch();
        let p = [
            Point2d::new(0.0, 0.0),
            Point2d::new(10.0, 0.0),
            Point2d::new(10.0, 10.0),
            Point2d::new(0.0, 10.0),
        ];
        let ids: Vec<_> = p.iter().map(|q| s.add_point(*q)).collect();
        s.add_line(ids[0], ids[1]).expect("ab");
        s.add_line(ids[2], ids[1]).expect("cb reversed");
        s.add_line(ids[2], ids[3]).expect("cd");
        s.add_line(ids[0], ids[3]).expect("ad reversed");
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 1);
        let lp = &topo.loops()[0];
        assert_eq!(lp.edges.len(), 4);
        assert!(
            lp.orientations.iter().any(|o| !o),
            "at least one edge must be traversed reversed"
        );
        assert!(topo.is_valid_for_extrusion());
    }

    #[test]
    fn disjoint_rectangles_are_two_regions() {
        let s = sketch();
        s.add_polyline(
            vec![
                Point2d::new(0.0, 0.0),
                Point2d::new(10.0, 0.0),
                Point2d::new(10.0, 10.0),
                Point2d::new(0.0, 10.0),
            ],
            true,
        )
        .expect("rect 1");
        s.add_polyline(
            vec![
                Point2d::new(100.0, 0.0),
                Point2d::new(110.0, 0.0),
                Point2d::new(110.0, 10.0),
                Point2d::new(100.0, 10.0),
            ],
            true,
        )
        .expect("rect 2");
        let topo = analyze(&s);
        assert_eq!(topo.loops().len(), 2);
        assert_eq!(topo.regions().len(), 2);
        assert_eq!(topo.profile_type(), ProfileType::Disjoint);
        assert!(topo.is_valid_for_extrusion());
    }
}

#[cfg(test)]
mod spline_profile_tests {
    //! Splines as profile boundaries (SKETCH-DCM showpiece slice,
    //! 2026-06-13): a line+spline closed chain and a closed spline
    //! must both form extrudable regions.
    use super::*;
    use crate::sketch2d::{Sketch, SketchAnchor, Spline2d, Tolerance2d};

    #[test]
    fn line_plus_spline_chain_forms_a_region() {
        let s = Sketch::new("t".to_string(), SketchAnchor::xy());
        // Open cubic B-Spline from (0,0) to (40,0) bulging upward;
        // clamped knot vector so evaluate(0)/evaluate(1) hit the
        // endpoint control points exactly.
        s.add_bspline(
            3,
            vec![
                Point2d::new(0.0, 0.0),
                Point2d::new(10.0, 25.0),
                Point2d::new(30.0, 25.0),
                Point2d::new(40.0, 0.0),
            ],
            vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        )
        .expect("bspline must construct");
        // Straight return edge closing the chain.
        let a = s.add_point(Point2d::new(40.0, 0.0));
        let b = s.add_point(Point2d::new(0.0, 0.0));
        s.add_line(a, b).expect("closing line");

        let topo = SketchTopology::analyze(&s, &Tolerance2d::default()).expect("analysis succeeds");
        assert_eq!(topo.loops().len(), 1, "spline+line loop expected");
        assert_eq!(topo.regions().len(), 1);
        assert!(topo.is_valid_for_extrusion());
        // Bounds must include the spline's bulge (control hull up to
        // y=25), not just the chord at y=0.
        let (_min, max) = topo.loops()[0].bounds;
        assert!(
            max.y > 10.0,
            "loop bounds must cover the spline bulge, got max.y={}",
            max.y
        );
    }
}

#[cfg(test)]
mod ellipse_profile_tests {
    use super::*;
    use crate::sketch2d::{Sketch, SketchAnchor, Tolerance2d};

    #[test]
    fn lone_ellipse_is_a_closed_simple_profile() {
        let s = Sketch::new("t".to_string(), SketchAnchor::xy());
        s.add_ellipse(Point2d::new(0.0, 0.0), 20.0, 10.0, 0.0)
            .expect("ellipse must construct");
        let topo = SketchTopology::analyze(&s, &Tolerance2d::default()).expect("analysis succeeds");
        assert_eq!(topo.loops().len(), 1, "single-edge ellipse loop");
        assert_eq!(topo.regions().len(), 1);
        assert!(topo.is_valid_for_extrusion());
        let area = topo.loops()[0].area;
        let expected = std::f64::consts::PI * 20.0 * 10.0;
        assert!(
            (area - expected).abs() < 1e-6,
            "pi*a*b from bounds fallback, got {area} want {expected}"
        );
    }

    #[test]
    fn ellipse_inside_rectangle_is_a_hole() {
        let s = Sketch::new("t".to_string(), SketchAnchor::xy());
        s.add_polyline(
            vec![
                Point2d::new(-50.0, -30.0),
                Point2d::new(50.0, -30.0),
                Point2d::new(50.0, 30.0),
                Point2d::new(-50.0, 30.0),
            ],
            true,
        )
        .expect("rect");
        s.add_ellipse(Point2d::new(0.0, 0.0), 20.0, 10.0, 0.0)
            .expect("ellipse");
        let topo = SketchTopology::analyze(&s, &Tolerance2d::default()).expect("analysis succeeds");
        assert_eq!(topo.regions().len(), 1, "ellipse nests as hole");
        assert_eq!(topo.regions()[0].inner_loops.len(), 1);
    }
}

#[cfg(test)]
mod join_tolerance_tests {
    //! CADGenBench 2026-12-04 K2 / Neon N5: closed arc+line profiles were
    //! refused as "Open" with `open_endpoints: []` -- the join hash
    //! saturated `i32` past 0.21 mm and the walker closed loops at 1e-6
    //! while arcs given by angles end ~5e-6 off the line ends.
    use super::*;
    use crate::sketch2d::profile_contacts::profile_contacts;
    use crate::sketch2d::{Sketch, SketchAnchor, Tolerance2d};

    fn analyze(s: &Sketch) -> SketchTopology {
        SketchTopology::analyze(s, &Tolerance2d::default()).expect("analysis succeeds")
    }

    /// The exact K2 recipe: two R100 arcs from 7-digit angles, two lines
    /// through the 4-decimal flat ends at y = +-54.
    fn k2_d_profile(right_arc_end: f64) -> Sketch {
        let s = Sketch::new("k2".to_string(), SketchAnchor::xy());
        s.add_arc_center_angles(Point2d::new(0.0, 0.0), 100.0, -0.5704371, right_arc_end)
            .expect("right arc");
        let a = s.add_point(Point2d::new(84.1665, 54.0));
        let b = s.add_point(Point2d::new(-84.1665, 54.0));
        s.add_line(a, b).expect("top flat");
        s.add_arc_center_angles(Point2d::new(0.0, 0.0), 100.0, 2.5711556, 3.7120297)
            .expect("left arc");
        let c = s.add_point(Point2d::new(-84.1665, -54.0));
        let d = s.add_point(Point2d::new(84.1665, -54.0));
        s.add_line(c, d).expect("bottom flat");
        s
    }

    #[test]
    fn k2_arc_line_loop_with_angle_drift_closes_and_is_contact_free() {
        let s = k2_d_profile(0.5704371);
        let topo = analyze(&s);
        assert_eq!(
            topo.profile_type(),
            ProfileType::Simple,
            "one closed region"
        );
        assert_eq!(topo.loops().len(), 1);
        assert_eq!(topo.loops()[0].edges.len(), 4);
        assert!(topo.is_valid_for_extrusion(), "issues: {:?}", topo.issues());
        assert!(topo.open_endpoints().is_empty());
        let contacts = profile_contacts(&s);
        assert!(contacts.is_free(), "joins are not contacts: {contacts:?}");
    }

    #[test]
    fn materialised_k2_loop_is_welded_exactly_at_every_join() {
        let s = k2_d_profile(0.5704371);
        let topo = analyze(&s);
        let AnalyticLoop::Edges(edges) =
            ProfileExtractor::analytic_loop_edges(&s, &topo, &topo.loops()[0]).expect("loop")
        else {
            panic!("arc+line loop lifts analytically");
        };
        let n = edges.len();
        for k in 0..n {
            let (_, a_end) = profile_edge_ends(&edges[k]).expect("ends");
            let (b_start, _) = profile_edge_ends(&edges[(k + 1) % n]).expect("ends");
            let gap = (a_end[0] - b_start[0]).hypot(a_end[1] - b_start[1]);
            assert!(gap <= 1e-12, "join {k} left open by {gap:e}");
        }
    }

    /// An arc closed by a spline, each join 3e-5 mm open (inside the join
    /// tolerance). A clamped spline passes through its end control points,
    /// so moving that point onto the arc's end is an exact weld -- it was
    /// refused as "neither curve is straight" (review of kernel round 2).
    #[test]
    fn a_spline_join_inside_the_tolerance_is_welded_exactly() {
        let mut edges = vec![
            ProfileEdge::Arc {
                center: [0.0, 0.0],
                radius: 10.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::PI,
                ccw: true,
            },
            ProfileEdge::Nurbs {
                degree: 1,
                control_points: vec![[-10.0 + 3e-5, 0.0], [0.0, -5.0], [10.0, 3e-5]],
                weights: None,
                knots: vec![0.0, 0.0, 0.5, 1.0, 1.0],
            },
        ];
        weld_loop_joins(&mut edges, &[]).expect("a spline end can be welded exactly");
        for k in 0..2 {
            let (_, a_end) = profile_edge_ends(&edges[k]).expect("ends");
            let (b_start, _) = profile_edge_ends(&edges[(k + 1) % 2]).expect("ends");
            let gap = (a_end[0] - b_start[0]).hypot(a_end[1] - b_start[1]);
            assert!(gap <= 1e-12, "join {k} left open by {gap:e}");
        }
    }

    #[test]
    fn a_real_gap_is_named_by_both_curves_both_ends_and_the_distance() {
        // Shorten the right arc: its top end drops ~0.0084 mm below the
        // flat's end -- a real miss, 84x the join tolerance.
        let s = k2_d_profile(0.5703371);
        let topo = analyze(&s);
        assert_eq!(topo.profile_type(), ProfileType::Open);
        let open = topo.open_endpoints();
        assert_eq!(open.len(), 2, "the two ends of the miss: {open:?}");
        let gaps: Vec<_> = topo
            .issues()
            .iter()
            .filter_map(|i| match i {
                TopologyIssue::Gap {
                    entity1,
                    entity2,
                    distance,
                    points,
                } => Some((*entity1, *entity2, *distance, *points)),
                _ => None,
            })
            .collect();
        assert_eq!(gaps.len(), 1, "one mutual-nearest pair: {gaps:?}");
        let (e1, e2, distance, points) = gaps[0];
        let kinds = [e1.kind_name(), e2.kind_name()];
        assert!(
            kinds.contains(&"arc") && kinds.contains(&"line"),
            "{kinds:?}"
        );
        assert!(
            distance > 1e-3 && distance < 2e-2,
            "gap distance {distance}"
        );
        assert!(
            (points[0].distance_to(&points[1]) - distance).abs() < 1e-12,
            "the points are the gap's ends"
        );
    }

    #[test]
    fn a_lone_circle_has_no_open_end() {
        let s = Sketch::new("c".to_string(), SketchAnchor::xy());
        s.add_circle(Point2d::new(40.0, 30.0), 12.0)
            .expect("circle");
        let topo = analyze(&s);
        assert!(topo.is_valid_for_extrusion());
        assert!(
            topo.open_endpoints().is_empty(),
            "{:?}",
            topo.open_endpoints()
        );
    }

    #[test]
    fn two_lines_whose_ends_miss_by_more_than_the_join_tolerance_stay_open() {
        // 2e-4 apart: twice the join tolerance -- never silently bridged.
        let s = Sketch::new("t".to_string(), SketchAnchor::xy());
        let p = |x: f64, y: f64| s.add_point(Point2d::new(x, y));
        let (a, b, c, d) = (p(0.0, 0.0), p(50.0, 0.0), p(50.0, 40.0), p(0.0002, 0.0));
        s.add_line(a, b).expect("ab");
        s.add_line(b, c).expect("bc");
        s.add_line(c, d).expect("cd");
        let topo = analyze(&s);
        assert_eq!(topo.profile_type(), ProfileType::Open);
        assert_eq!(topo.open_endpoints().len(), 2);
    }
}

/// Region nesting and the revolve axis check read the TRUE curves, never
/// their chords (2026-12-22, CADGenBench 105 #39 / 110 #67: bores in the
/// bulge of an outline lobe were read as outside it). The part-level
/// reproductions live in `tests/sketch_extrude_keeps_every_loop.rs`; these
/// pin each curve kind's containment on its own.
#[cfg(test)]
mod true_curve_containment_tests {
    use super::*;
    use crate::sketch2d::{Sketch, SketchAnchor, Tolerance2d};
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

    fn analyze(s: &Sketch) -> SketchTopology {
        SketchTopology::analyze(s, &Tolerance2d::default()).expect("analysis succeeds")
    }

    fn sketch() -> Sketch {
        Sketch::new("t".to_string(), SketchAnchor::xy())
    }

    /// A stadium: flats y = ±5 for x ∈ [-10, 10], R5 end arcs. Its chord
    /// polygon is the 20 x 10 rectangle; the arcs bulge to x = ±15.
    fn stadium(s: &Sketch) {
        let a = s.add_point(Point2d::new(-10.0, -5.0));
        let b = s.add_point(Point2d::new(10.0, -5.0));
        let c = s.add_point(Point2d::new(10.0, 5.0));
        let d = s.add_point(Point2d::new(-10.0, 5.0));
        s.add_line(a, b).expect("bottom");
        s.add_line(c, d).expect("top");
        s.add_arc_center_angles(Point2d::new(10.0, 0.0), 5.0, -FRAC_PI_2, FRAC_PI_2)
            .expect("right end");
        s.add_arc_center_angles(Point2d::new(-10.0, 0.0), 5.0, FRAC_PI_2, 3.0 * FRAC_PI_2)
            .expect("left end");
    }

    #[test]
    fn a_circle_in_an_arc_bulge_is_a_hole() {
        let s = sketch();
        stadium(&s);
        // Wholly in the right bulge, outside the chord rectangle.
        s.add_circle(Point2d::new(12.5, 0.0), 1.0).expect("bore");
        let topo = analyze(&s);
        assert_eq!(topo.regions().len(), 1, "{:?}", topo.regions());
        assert_eq!(topo.regions()[0].inner_loops.len(), 1);
    }

    #[test]
    fn a_circle_beside_an_arc_bulge_is_its_own_region() {
        let s = sketch();
        stadium(&s);
        // Inside the stadium's box, outside the arc: x = 14.6 at y = 4.
        s.add_circle(Point2d::new(14.6, 4.6), 0.3).expect("island");
        let topo = analyze(&s);
        assert_eq!(topo.regions().len(), 2, "{:?}", topo.regions());
        assert!(topo.regions().iter().all(|r| r.inner_loops.is_empty()));
    }

    /// A circle reaching the chord line of an arc (centred at (8, 0), r 2:
    /// it touches the right arc's chord x = 10 at (10, 0)) still nests.
    #[test]
    fn a_circle_touching_a_chord_line_still_nests() {
        let s = sketch();
        stadium(&s);
        s.add_circle(Point2d::new(8.0, 0.0), 2.0).expect("bore");
        let topo = analyze(&s);
        assert_eq!(topo.regions().len(), 1);
        assert_eq!(topo.regions()[0].inner_loops.len(), 1);
    }

    /// A rotated ellipse holds only what is inside its true curve: the old
    /// test used the ellipse inscribed in its bounding box, which is far
    /// wider than a slim 45° ellipse at its waist.
    #[test]
    fn a_circle_beside_a_rotated_ellipse_waist_is_not_its_hole() {
        let s = sketch();
        s.add_ellipse(Point2d::new(0.0, 0.0), 20.0, 5.0, FRAC_PI_4)
            .expect("ellipse");
        // 8 mm off-centre along the minor axis: outside (b = 5).
        s.add_circle(Point2d::new(-5.657, 5.657), 1.0)
            .expect("island");
        // 12 mm along the major axis: inside.
        s.add_circle(Point2d::new(8.485, 8.485), 1.0).expect("bore");
        let topo = analyze(&s);
        assert_eq!(topo.regions().len(), 2, "{:?}", topo.regions());
        let holes: usize = topo.regions().iter().map(|r| r.inner_loops.len()).sum();
        assert_eq!(holes, 1, "only the circle on the major axis is a hole");
    }

    /// A spline bulge holds a circle its chord does not reach: the
    /// D-shape of a straight edge and a cubic bulging to y ≈ 18.75.
    #[test]
    fn a_circle_in_a_spline_bulge_is_a_hole() {
        let s = sketch();
        s.add_bspline(
            3,
            vec![
                Point2d::new(0.0, 0.0),
                Point2d::new(10.0, 25.0),
                Point2d::new(30.0, 25.0),
                Point2d::new(40.0, 0.0),
            ],
            vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        )
        .expect("bspline");
        let a = s.add_point(Point2d::new(40.0, 0.0));
        let b = s.add_point(Point2d::new(0.0, 0.0));
        s.add_line(a, b).expect("closing line");
        s.add_circle(Point2d::new(20.0, 10.0), 2.0).expect("bore");
        let topo = analyze(&s);
        assert_eq!(topo.regions().len(), 1, "{:?}", topo.regions());
        assert_eq!(topo.regions()[0].inner_loops.len(), 1);
    }

    /// Every loop is in the ledger exactly once, by name and role.
    #[test]
    fn the_loop_ledger_names_every_loop_and_its_role() {
        let s = sketch();
        stadium(&s);
        s.add_circle(Point2d::new(12.5, 0.0), 1.0).expect("bore");
        s.add_circle(Point2d::new(-12.5, 0.0), 1.0).expect("bore");
        let topo = analyze(&s);
        let ledger = topo.loop_ledger().expect("every loop accounted for");
        assert_eq!(ledger.len(), 3);
        let outlines: Vec<_> = ledger
            .iter()
            .filter(|u| u.role == LoopRole::Outline)
            .collect();
        assert_eq!(outlines.len(), 1);
        assert!(
            outlines[0].entities.contains("Line2d_") && outlines[0].entities.contains("Arc2d_")
        );
        assert_eq!(
            ledger.iter().filter(|u| u.role == LoopRole::Hole).count(),
            2
        );
        assert!(ledger.iter().all(|u| u.region == 0));
    }

    /// An arc whose ends lie on one side of a revolve axis but which bulges
    /// across it crosses the axis: the old chord test let it through.
    #[test]
    fn an_arc_bulging_across_the_revolve_axis_is_refused() {
        let s = sketch();
        // Ends at x = 3, bulging to x = -2 (centre (3, 0), R5, left half).
        let a = s.add_point(Point2d::new(3.0, 5.0));
        let b = s.add_point(Point2d::new(10.0, 5.0));
        let c = s.add_point(Point2d::new(10.0, -5.0));
        let d = s.add_point(Point2d::new(3.0, -5.0));
        s.add_line(a, b).expect("top");
        s.add_line(b, c).expect("right");
        s.add_line(c, d).expect("bottom");
        s.add_arc_center_angles(Point2d::new(3.0, 0.0), 5.0, FRAC_PI_2, 3.0 * FRAC_PI_2)
            .expect("bulge");
        let topo = analyze(&s);
        assert!(topo.is_valid_for_extrusion(), "{:?}", topo.issues());
        let about_y = ProfileExtractor::extract_for_revolution(
            &topo,
            &Point2d::new(0.0, 0.0),
            &Vector2d::new(0.0, 1.0),
        );
        assert!(
            about_y.is_err(),
            "the arc reaches x = -2 across the axis x = 0"
        );
        // The same profile about x = -3 stays clear of the axis.
        assert!(ProfileExtractor::extract_for_revolution(
            &topo,
            &Point2d::new(-3.0, 0.0),
            &Vector2d::new(0.0, 1.0),
        )
        .is_ok());
    }
}

use super::*;

/// Per-vertex tolerance: a graph node already stamped with a wider
/// tolerance must absorb a new intersection point that lies inside
/// its tolerance sphere, even when that point is well outside the
/// global Tolerance::default() radius.
#[test]
fn intersection_vertex_respects_per_vertex_tolerance() {
    use crate::math::Point3;
    let mut model = BRepModel::new();

    // Reserve vertex id 0; the boolean pipeline reserves it as an
    // "unresolved" sentinel and `find_or_create_intersection_vertex`
    // skips it when scanning graph nodes for merge candidates.
    let _sentinel = model.vertices.add_or_find(0.0, 0.0, -100.0, 1e-9);

    // Seed an existing vertex and stamp it with a wide tolerance.
    let existing = model.vertices.add_or_find(0.0, 0.0, 0.0, 1e-9);
    assert_ne!(existing, 0, "test setup: seeded vertex must not be id 0");
    let widened = 1e-3;
    assert!(model.vertices.set_tolerance(existing, widened));

    // Build a graph node referencing that vertex so the intersection
    // helper considers it as a merge candidate.
    let mut graph = IntersectionGraph::new();
    graph.nodes.insert(
        existing,
        GraphNode {
            incident_edges: BTreeSet::new(),
        },
    );

    // A new intersection 2e-4 away from the seed: outside the global
    // default tolerance (1e-9) but well inside the widened sphere
    // (1e-3). Must merge with the existing vertex, not duplicate.
    let probe = Point3::new(2.0e-4, 0.0, 0.0);
    let tol = Tolerance::default();
    let merged = find_or_create_intersection_vertex(&mut model, &graph, probe, &tol, 0.0);
    assert_eq!(
        merged, existing,
        "per-vertex tolerance sphere must absorb hits inside it"
    );

    // A new intersection 5e-3 away — outside even the widened
    // sphere — must create a fresh vertex.
    let far = Point3::new(5.0e-3, 0.0, 0.0);
    let fresh = find_or_create_intersection_vertex(&mut model, &graph, far, &tol, 0.0);
    assert_ne!(
        fresh, existing,
        "hits outside every tolerance sphere must create a new vertex"
    );
}

/// Stamping behaviour: a new intersection vertex created with a
/// non-trivial geometric residual must persist that residual as its
/// per-vertex tolerance, so subsequent merge predicates see the
/// uncertainty radius the intersection finder reported.
#[test]
fn new_intersection_vertex_stamps_geometric_residual() {
    use crate::math::Point3;
    let mut model = BRepModel::new();
    // Reserve vertex id 0 (sentinel — see test above).
    let _sentinel = model.vertices.add_or_find(0.0, 0.0, -100.0, 1e-9);
    let graph = IntersectionGraph::new();

    let tol = Tolerance::default();
    let residual = 7.5e-5;
    let probe = Point3::new(1.0, 2.0, 3.0);

    let vid = find_or_create_intersection_vertex(&mut model, &graph, probe, &tol, residual);

    let stamped = model
        .vertices
        .get_tolerance(vid)
        .expect("new vertex must have a tolerance");
    assert!(
        stamped >= residual,
        "vertex tolerance {} must be >= geometric residual {}",
        stamped,
        residual
    );
}

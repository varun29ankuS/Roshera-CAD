use super::*;

// =============================================
// Face classification tests
// =============================================

#[test]
fn test_face_grouping_all_isolated() {
    // face-grouping is origin-agnostic; we set `from_solid = 0` as a
    // don't-care fixture value (the test exercises only adjacency).
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face: 0,
            surface: 0,
            boundary_edges: vec![(1, true), (2, true), (3, true)],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 1,
            surface: 1,
            boundary_edges: vec![(4, true), (5, true), (6, true)],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    // Faces that share no edge are separate components, each its own shell
    // (a sphere or a torus is one closed face). Lumping them into one shell
    // gave two apart spheres one shell with Euler count 4, which the topology
    // certificate could not count (b4286ed6, the peer-body contract).
    let model = BRepModel::new();
    let groups = group_faces_by_adjacency(&faces, &model);
    assert_eq!(groups.len(), 2, "each isolated face is a shell of its own");
    assert!(groups.iter().all(|g| g.len() == 1));
}

#[test]
fn test_face_grouping_shared_edges() {
    // face-grouping is origin-agnostic; we set `from_solid = 0` as a
    // don't-care fixture value (the test exercises only adjacency).
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face: 0,
            surface: 0,
            boundary_edges: vec![(1, true), (2, true), (3, true)],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 1,
            surface: 1,
            boundary_edges: vec![(3, true), (4, true), (5, true)],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 2,
            surface: 2,
            boundary_edges: vec![(10, true), (11, true), (12, true)],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let model = BRepModel::new();
    let groups = group_faces_by_adjacency(&faces, &model);
    assert_eq!(
        groups.len(),
        2,
        "Should have 2 groups: connected pair + isolated"
    );
}

#[test]
fn test_select_faces_union() {
    // Origins: face 0 from A, face 1 from B, face 2 boundary from A.
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face: 0,
            surface: 0,
            boundary_edges: vec![],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 1,
            surface: 1,
            boundary_edges: vec![],
            classification: FaceClassification::Inside,
            from_solid: 1,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 2,
            surface: 2,
            boundary_edges: vec![],
            classification: FaceClassification::OnBoundary,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let selected = select_faces_for_operation(&faces, BooleanOp::Union, 0, 1);
    assert_eq!(selected.len(), 2);
    assert!(selected
        .iter()
        .all(|f| f.classification != FaceClassification::Inside));
}

#[test]
fn test_select_faces_intersection() {
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face: 0,
            surface: 0,
            boundary_edges: vec![],
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 1,
            surface: 1,
            boundary_edges: vec![],
            classification: FaceClassification::Inside,
            from_solid: 1,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 2,
            surface: 2,
            boundary_edges: vec![],
            classification: FaceClassification::OnBoundary,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let selected = select_faces_for_operation(&faces, BooleanOp::Intersection, 0, 1);
    assert_eq!(selected.len(), 2);
    assert!(selected
        .iter()
        .all(|f| f.classification != FaceClassification::Outside));
}

#[test]
fn test_select_faces_difference() {
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face: 0,
            surface: 0,
            boundary_edges: vec![],
            classification: FaceClassification::Outside,
            from_solid: 0, // A outside B → keep
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 1,
            surface: 1,
            boundary_edges: vec![],
            classification: FaceClassification::Inside,
            from_solid: 0, // A inside B → discard
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 2,
            surface: 2,
            boundary_edges: vec![],
            classification: FaceClassification::Inside,
            from_solid: 1, // B inside A → keep (cavity wall)
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 3,
            surface: 3,
            boundary_edges: vec![],
            classification: FaceClassification::Outside,
            from_solid: 1, // B outside A → discard
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let selected = select_faces_for_operation(&faces, BooleanOp::Difference, 0, 1);
    assert_eq!(
        selected.len(),
        2,
        "Difference should keep A-outside + B-inside"
    );
    assert!(selected.iter().any(|f| f.original_face == 0));
    assert!(selected.iter().any(|f| f.original_face == 2));
}

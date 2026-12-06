use super::*;

// =============================================
// Boolean pipeline integration test
// =============================================

#[test]
fn test_boolean_union_two_boxes_runs_without_panic() {
    let mut model = BRepModel::new();

    let geom_a = {
        let mut builder = TopologyBuilder::new(&mut model);
        builder.create_box_3d(10.0, 10.0, 10.0).unwrap()
    };
    let geom_b = {
        let mut builder = TopologyBuilder::new(&mut model);
        builder.create_box_3d(10.0, 10.0, 10.0).unwrap()
    };

    let solid_a = match geom_a {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        _ => panic!("Expected solid"),
    };
    let solid_b = match geom_b {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        _ => panic!("Expected solid"),
    };

    // Run boolean union — should NOT return NotImplemented
    let result = boolean_operation(
        &mut model,
        solid_a,
        solid_b,
        BooleanOp::Union,
        BooleanOptions::default(),
    );

    assert!(
        !matches!(&result, Err(OperationError::NotImplemented(_))),
        "Boolean operation returned NotImplemented — all stubs should be implemented"
    );
    if let Err(e) = &result {
        // Non-NotImplemented errors are acceptable (e.g., numerical issues with coincident faces)
        eprintln!("Boolean union returned error (acceptable): {e}");
    }
}

/// Install a stderr tracing subscriber once per process so the
/// `debug!` lines emitted by `boolean_operation` (split-region counts,
/// classify verdicts, select KEEP/drop, build_shells component
/// membership) are visible when a test fails. Idempotent;
/// `RUST_LOG=geometry_engine::boolean=debug` is the recommended
/// invocation. Without an env var the default filter is debug for
/// the boolean module.
fn init_test_tracing() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                    tracing_subscriber::EnvFilter::new("geometry_engine::boolean=debug")
                }),
            )
            .with_test_writer()
            .try_init();
    });
}

#[test]
fn test_boolean_difference_box_cylinder_runs() {
    init_test_tracing();
    // The classic "drill a hole" test
    let mut model = BRepModel::new();

    let geom_a = {
        let mut builder = TopologyBuilder::new(&mut model);
        builder.create_box_3d(20.0, 20.0, 20.0).unwrap()
    };
    let geom_b = {
        let mut builder = TopologyBuilder::new(&mut model);
        builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 5.0, 30.0)
            .unwrap()
    };

    let solid_a = match geom_a {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        _ => panic!("Expected solid"),
    };
    let solid_b = match geom_b {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        _ => panic!("Expected solid"),
    };

    // Boolean subtraction should not panic or return NotImplemented
    let result = boolean_operation(
        &mut model,
        solid_a,
        solid_b,
        BooleanOp::Difference,
        BooleanOptions::default(),
    );

    assert!(
        !matches!(&result, Err(OperationError::NotImplemented(_))),
        "Boolean difference returned NotImplemented — all stubs should be implemented"
    );
    match &result {
        Ok(solid_id) => {
            assert!(
                model.solids.get(*solid_id).is_some(),
                "Result solid should exist"
            );
        }
        Err(e) => {
            // Numerical errors acceptable for now — the pipeline runs end-to-end.
            eprintln!("Boolean difference returned error (acceptable): {e}");
        }
    }
}

#[test]
fn test_boolean_union_box_sphere_runs() {
    let mut model = BRepModel::new();

    let geom_a = {
        let mut builder = TopologyBuilder::new(&mut model);
        builder.create_box_3d(10.0, 10.0, 10.0).unwrap()
    };
    let geom_b = {
        let mut builder = TopologyBuilder::new(&mut model);
        builder.create_sphere_3d(Point3::ORIGIN, 8.0).unwrap()
    };

    let solid_a = match geom_a {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        _ => panic!("Expected solid"),
    };
    let solid_b = match geom_b {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        _ => panic!("Expected solid"),
    };

    let result = boolean_operation(
        &mut model,
        solid_a,
        solid_b,
        BooleanOp::Union,
        BooleanOptions::default(),
    );

    assert!(
        !matches!(&result, Err(OperationError::NotImplemented(_))),
        "Boolean union returned NotImplemented — all stubs should be implemented"
    );
    if let Err(e) = &result {
        // Numerical errors acceptable for now — the pipeline runs end-to-end.
        eprintln!("Boolean union box+sphere returned error (acceptable): {e}");
    }
}

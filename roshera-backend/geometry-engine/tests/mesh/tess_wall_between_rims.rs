//! A hole's wall is meshed as one strip from rim to rim: no point inside it,
//! no more facets than its rims ask for, and the same solid as before.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::f64::consts::PI;

use geometry_engine::harness::watertight::manifold_report_mesh;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

#[test]
fn a_hole_through_a_plate_is_one_strip_round() {
    let mut m = BRepModel::new();
    let plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("plate"),
    );
    let (radius, base) = (3.0, Point3::new(4.0, -2.0, -20.0));
    let drill = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(base, Vector3::Z, radius, 40.0)
            .expect("drill"),
    );
    let part = boolean_operation(
        &mut m,
        plate,
        drill,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("hole");
    let shell = m.solids.get(part).expect("part").outer_shell;
    let walls: Vec<u32> = m
        .shells
        .get(shell)
        .expect("shell")
        .faces
        .iter()
        .copied()
        .filter(|&f| {
            let face = m.faces.get(f).expect("face");
            m.surfaces
                .get(face.surface_id)
                .expect("surface")
                .type_name()
                == "Cylinder"
        })
        .collect();
    assert!(!walls.is_empty(), "the hole has a wall");

    for params in [TessellationParams::default(), TessellationParams::fine()] {
        let mesh = tessellate_solid(m.solids.get(part).expect("part"), &m, &params);
        let report = manifold_report_mesh(&mesh, 1e-6).expect("a mesh");
        assert!(
            report.closed && report.manifold && report.oriented,
            "{report:?}"
        );

        let on_wall: Vec<[u32; 3]> = mesh
            .triangles
            .iter()
            .zip(&mesh.face_map)
            .filter(|(_, f)| walls.contains(f))
            .map(|(t, _)| *t)
            .collect();
        let at = |i: u32| mesh.vertices[i as usize].position;
        // Every corner on a rim, and each rim's chords once each.
        let mut round = [0usize; 2];
        for t in &on_wall {
            let top = t.iter().filter(|&&i| (at(i).z - 10.0).abs() < 1e-9).count();
            let bottom = t.iter().filter(|&&i| (at(i).z + 10.0).abs() < 1e-9).count();
            assert_eq!(top + bottom, 3, "a corner inside the wall");
            round[usize::from(top == 2)] += 1;
        }
        assert_eq!(round[0], round[1], "facets on the two rims");
        assert!(round[0] >= 16, "{} chords round a rim", round[0]);

        // The prism whose base is the rim's polygon.
        let chords = round[0] as f64;
        let area = 0.5 * chords * radius * radius * (2.0 * PI / chords).sin();
        let want = 20.0 * (40.0 * 30.0 - area);
        let volume: f64 = mesh
            .triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| at(i).to_vec());
                a.dot(&b.cross(&c)) / 6.0
            })
            .sum();
        assert!(
            (volume - want).abs() < 1e-3 * PI * radius * radius * 20.0,
            "{volume}, want {want}"
        );
    }
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A patch small beside its torus, on the inside of the ring: part 240 of the
//! CADGenBench set has one 1.5 mm across on a tube of radius 29.5, its four
//! edges cubics. Its rim bows by a hundredth of a millimetre, was read as a
//! flat cut, and all of the ring past that plane was drawn for the patch.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::primitives::curve::{NurbsCurve, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::Solid;
use geometry_engine::primitives::surface::Torus;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

#[test]
fn a_patch_small_beside_its_torus_is_drawn_no_wider_than_it_is() {
    let p = |x: f64, y: f64, z: f64| Point3::new(x, y, z);
    let mut m = BRepModel::new();
    let corners = [
        p(5.732826029209, -26.62378059518, -20.02652180763),
        p(5.567521630557, -26.59320498572, -20.02676211358),
        p(4.234197256692, -26.330675316, -20.04422404892),
        p(5.442258268403, -27.24690388921, -19.94667390063),
    ];
    let v = corners.map(|c| m.vertices.add_unchecked_with_tolerance(c.x, c.y, c.z, 1e-4));
    let mut edge = |a: usize, b: usize, cps: [Point3; 4]| {
        let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let c = NurbsCurve::new(3, cps.to_vec(), vec![1.0; 4], knots).unwrap();
        let c = m.curves.add(Box::new(c));
        m.edges.add(Edge::new(
            0,
            v[a],
            v[b],
            c,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ))
    };
    let edges = [
        (
            edge(
                0,
                1,
                [
                    p(5.732825382413, -26.62378070235, -20.02652180763),
                    p(5.677671234059, -26.61373049633, -20.02652180763),
                    p(5.622569740278, -26.60353769543, -20.02660191816),
                    p(5.567521630557, -26.59320395326, -20.02676212958),
                ],
            ),
            true,
        ),
        (
            edge(
                1,
                2,
                [
                    p(5.567521630557, -26.59320391686, -20.02676213015),
                    p(5.132638225813, -26.512206132, -20.02801789844),
                    p(4.688085864681, -26.42501071365, -20.03415414325),
                    p(4.23419732, -26.33067531689, -20.04422406268),
                ],
            ),
            true,
        ),
        (
            edge(
                3,
                2,
                [
                    p(5.442265448626, -27.24688822637, -19.94660032467),
                    p(5.056104769891, -26.98981201157, -19.96364154911),
                    p(4.653063477686, -26.68514725961, -19.99861319477),
                    p(4.23419702916, -26.33068502429, -20.04429671665),
                ],
            ),
            false,
        ),
        (
            edge(
                0,
                3,
                [
                    p(5.732825446433, -26.62378021982, -20.02644294156),
                    p(5.635201922179, -26.83313333905, -20.02616790049),
                    p(5.537505790961, -27.0426436776, -19.99937431464),
                    p(5.442265448626, -27.24688822637, -19.94660032467),
                ],
            ),
            false,
        ),
    ];
    let ring = Torus::new(
        p(4.060338929165, -25.85069778789, -17.1028943996),
        Vector3::new(0.906991562934, -0.417071562031, 5.846038754661e-2),
        32.446635896282,
        29.467642714969,
    )
    .unwrap();
    let ring = m.surfaces.add(Box::new(ring));
    let mut lp = Loop::new(0, LoopType::Outer);
    for (e, forward) in edges {
        lp.add_edge(e, forward);
    }
    let lp = m.loops.add(lp);
    let mut shell = Shell::new(0, ShellType::Open);
    shell.add_face(
        m.faces
            .add(Face::new(0, ring, lp, FaceOrientation::Backward)),
    );
    let shell = m.shells.add(shell);
    let id = m.solids.add(Solid::new(0, shell));
    let solid = m.solids.get(id).unwrap();
    // As the self-intersection check meshes, and finer.
    for chord in [0.5, 0.1, 0.01] {
        let params = TessellationParams {
            chord_tolerance: chord,
            ..TessellationParams::audit()
        };
        let mesh = tessellate_solid(&solid, &m, &params);
        assert!(!mesh.triangles.is_empty(), "chord {chord}: nothing drawn");
        let far = mesh
            .vertices
            .iter()
            .map(|q| q.position.distance(&corners[0]))
            .fold(0.0, f64::max);
        assert!(far < 1.6, "chord {chord}: drawn {far} mm away");
    }
}

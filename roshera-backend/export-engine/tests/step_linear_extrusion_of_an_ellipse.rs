// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A STEP SURFACE_OF_LINEAR_EXTRUSION whose swept curve is an ELLIPSE: an
//! elliptic cylinder, the wall of an oval pocket or of a round hole cut at
//! an angle. The importer swept lines, circles and B-splines but not
//! ellipses: the surface did not resolve, its faces were dropped, and the
//! shell they belonged to could not close -- CADGenBench part 133 imported
//! as no solid at all for four such walls.

use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Tolerance, Vector3};

fn envelope(body: &str) -> String {
    format!(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('oval'),'2;1');\n\
         FILE_NAME('oval.step','2026-01-01T00:00:00',(''),(''),'','','');\n\
         FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\nDATA;\n{body}\nENDSEC;\n\
         END-ISO-10303-21;\n"
    )
}

/// A quarter of an elliptic wall, semi-axes 15 along X and 10 along Y, 5
/// tall along +Z: the ellipse in z = 0 swept by the vector (0, 0, 1). ISO
/// 10303-42: the surface is curve(u) + v * axis and its normal is
/// d/du x d/dv -- the ellipse's tangent (counter-clockwise about +Z) crossed
/// with +Z, which points AWAY from the axis. With `same_sense = .T.` the
/// face's outward side is away from the axis.
const WALL: &str = "#1=CARTESIAN_POINT('',(0.,0.,0.));
#2=DIRECTION('',(0.,0.,1.));
#3=DIRECTION('',(1.,0.,0.));
#4=AXIS2_PLACEMENT_3D('',#1,#2,#3);
#5=ELLIPSE('',#4,15.,10.);
#6=VECTOR('',#2,1.);
#7=SURFACE_OF_LINEAR_EXTRUSION('',#5,#6);
#11=CARTESIAN_POINT('',(15.,0.,0.));
#12=CARTESIAN_POINT('',(0.,10.,0.));
#13=CARTESIAN_POINT('',(0.,10.,5.));
#14=CARTESIAN_POINT('',(15.,0.,5.));
#21=VERTEX_POINT('',#11);
#22=VERTEX_POINT('',#12);
#23=VERTEX_POINT('',#13);
#24=VERTEX_POINT('',#14);
#33=CARTESIAN_POINT('',(0.,0.,5.));
#34=AXIS2_PLACEMENT_3D('',#33,#2,#3);
#35=ELLIPSE('',#34,15.,10.);
#36=CARTESIAN_POINT('',(0.,10.,0.));
#37=VECTOR('',#2,1.);
#38=LINE('',#36,#37);
#40=CARTESIAN_POINT('',(15.,0.,0.));
#41=VECTOR('',#2,1.);
#42=LINE('',#40,#41);
#51=EDGE_CURVE('',#21,#22,#5,.T.);
#52=EDGE_CURVE('',#22,#23,#38,.T.);
#53=EDGE_CURVE('',#24,#23,#35,.T.);
#54=EDGE_CURVE('',#21,#24,#42,.T.);
#61=ORIENTED_EDGE('',*,*,#51,.T.);
#62=ORIENTED_EDGE('',*,*,#52,.T.);
#63=ORIENTED_EDGE('',*,*,#53,.F.);
#64=ORIENTED_EDGE('',*,*,#54,.F.);
#70=EDGE_LOOP('',(#61,#62,#63,#64));
#71=FACE_OUTER_BOUND('',#70,.T.);
#80=ADVANCED_FACE('',(#71),#7,.T.);
#90=OPEN_SHELL('',(#80));
#91=SHELL_BASED_SURFACE_MODEL('',(#90));";

#[test]
fn an_ellipse_swept_along_a_line_is_imported_as_its_elliptic_wall() {
    let (model, report) = ExportEngine::new()
        .import_step_content(&envelope(WALL), "oval")
        .expect("imports");
    let unresolved: Vec<_> = report
        .warnings
        .iter()
        .filter(|w| w.entity == "SURFACE_OF_LINEAR_EXTRUSION" || w.entity == "ADVANCED_FACE")
        .collect();
    assert!(
        unresolved.is_empty(),
        "the extrusion and its face resolve: {unresolved:#?}"
    );
    let faces: Vec<_> = model.faces.iter().collect();
    assert_eq!(faces.len(), 1, "one face: {:#?}", report.warnings);
    let (_, face) = faces[0];
    let surface = model.surfaces.get(face.surface_id).expect("surface");

    // Points of the true elliptic wall, at three angles and heights, lie on
    // the imported surface, and its outward normal there is the ellipse's.
    for (angle, height) in [(0.3_f64, 1.0), (0.8, 2.5), (1.3, 4.0)] {
        let p = Point3::new(15.0 * angle.cos(), 10.0 * angle.sin(), height);
        let (u, v) = surface
            .closest_point(&p, Tolerance::default())
            .expect("projects");
        let q = surface.point_at(u, v).expect("evaluates");
        // The projection lands within its own tolerance of the point, and
        // where it lands is exactly on the ellipse: the surface is the
        // elliptic cylinder, not an approximation of it.
        assert!(
            (q - p).magnitude() < 1e-3,
            "the wall passes through {p:?}: nearest surface point {q:?}"
        );
        let on_ellipse = (q.x / 15.0).powi(2) + (q.y / 10.0).powi(2) - 1.0;
        assert!(
            on_ellipse.abs() < 1e-9,
            "the surface point {q:?} is on the ellipse: residual {on_ellipse:e}"
        );
        let n = surface.normal_at(u, v).expect("normal") * face.orientation.sign();
        // The outward normal of x^2/15^2 + y^2/10^2 = 1.
        let outward = Vector3::new(p.x / (15.0 * 15.0), p.y / (10.0 * 10.0), 0.0)
            .normalize()
            .expect("gradient");
        assert!(
            n.dot(&outward) > 0.999,
            "the face's outward normal {n:?} at {p:?} is the wall's {outward:?}"
        );
    }
}

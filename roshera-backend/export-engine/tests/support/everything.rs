//! A model with one of everything the kernel can hold: every curve, every
//! surface, every topology kind, and every attribute and side table set to
//! something other than what a new entity starts with. The numbers are chosen
//! not to survive a renormalisation, a rounding or a sampling.

use geometry_engine::gdt::{
    Annotation, Datum, DatumKind, DatumReferenceFrame, DimensionalTolerance, PlainHole, ThreadClaim,
};
use geometry_engine::labels::{
    EdgeSelectorSpec, Label, LabelAssertion, LabelKind, LabelTarget, SectionPlane, SelectorSpec,
};
use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::{Matrix4, Point2, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general::{boolean, SolvedBranch, SweptBranch};
use geometry_engine::operations::delete::delete_solid;
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::primitives::allocation::AllocationFacet;
use geometry_engine::primitives::blending_surfaces::{
    BlendingAlgorithm, BlendingQuality, CubicG2Blend, CurvatureConstraint, G2BlendingSurface,
    QuarticG2Blend,
};
use geometry_engine::primitives::curve::{
    Arc, Circle, Curve, Ellipse, Line, NurbsCurve, ParameterRange, Polyline,
};
use geometry_engine::primitives::edge::{Continuity, ManifoldKind};
use geometry_engine::primitives::face::{Face, FaceMaterial, FaceOrientation, TrimCurve};
use geometry_engine::primitives::fillet_surfaces::{
    CylindricalFillet, SphericalFillet, ToroidalFillet, VariableRadiusFillet,
};
use geometry_engine::primitives::helicoid::{Helicoid, HelicoidForm};
use geometry_engine::primitives::p_curve::{PCurve, PCurve2dKind};
use geometry_engine::primitives::persistent_id::PersistentId;
use geometry_engine::primitives::provenance::{
    AssemblyOccurrence, ConstructionGeometry, OperationKind, SolidProvenance,
};
use geometry_engine::primitives::qsic_curve::QsicCurve;
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::{
    Feature, FeatureType, HistoryNode, Material, Solid, SolidId, SolidRole,
};
use geometry_engine::primitives::spiral::Spiral;
use geometry_engine::primitives::surface::{
    Cone, Cylinder, GeneralNurbsSurface, Plane, RuledSurface, Sphere, Surface, SurfaceOfRevolution,
    Torus,
};
use geometry_engine::primitives::topology_builder::{
    BRepModel, GeometryId, SketchPlane, TopologyBuilder,
};
use geometry_engine::units::LengthUnit;
use std::collections::HashMap;

pub fn solid_of(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

/// A direction no constructor leaves as it is: of length 1 only to 1e-9.
fn odd(x: f64, y: f64, z: f64) -> Vector3 {
    let v = Vector3::new(x, y, z);
    v * ((1.0 + 3e-10) / v.magnitude())
}

fn line(a: [f64; 3], b: [f64; 3]) -> Line {
    Line::new(Point3::new(a[0], a[1], a[2]), Point3::new(b[0], b[1], b[2]))
}

/// The first curve of kind `C` that drilling a ring along `axis` leaves, moved
/// by a map that rounds every number of it.
fn drilled<C: Curve + 'static>(axis: Vector3) -> Box<dyn Curve> {
    let mut m = BRepModel::new();
    let mut b = TopologyBuilder::new(&mut m);
    let ring = solid_of(
        b.create_torus_3d(Point3::ORIGIN, Vector3::Z, 10.0, 3.0)
            .expect("ring"),
    );
    let from = Point3::new(10.0, 0.5, 0.0) - axis * 10.0;
    let drill = solid_of(b.create_cylinder_3d(from, axis, 1.7, 20.0).expect("drill"));
    let op = BooleanOp::Difference;
    boolean(&mut m, ring, drill, op, BooleanOptions::default()).expect("cut");
    let (_, c) = m
        .curves
        .iter()
        .find(|(_, c)| c.as_any().is::<C>())
        .expect("a curve of the kind");
    let turn = Matrix4::rotation_x(0.7) * Matrix4::uniform_scale(1.37);
    c.transform(&(Matrix4::from_translation(&Vector3::new(0.1, 7.3, -2.9)) * turn))
}

/// Every kind of curve, by name, each with fields a constructor would not give.
pub fn curves() -> Vec<(&'static str, Box<dyn Curve>)> {
    let c = Point3::new(0.1, 0.2, 0.3);
    let part = ParameterRange {
        start: 0.1,
        end: 0.7,
    };
    let mut l = line([0.1, 0.2, 0.3], [7.0 / 3.0, 1e-17, -4.0]);
    l.range = part;
    let mut backwards = Arc::with_x_axis(
        c,
        Vector3::new(0.3, -0.4, 0.866),
        Vector3::new(1.0, 0.75, 0.0),
        2.5,
        0.3,
        -1.7,
    )
    .expect("arc");
    backwards.normal = odd(0.3, -0.4, 0.866);
    let mut limited = Arc::new(c, Vector3::Z, 1.0 / 3.0, 6.1, 1.9).expect("arc");
    limited.range = part;
    let tilted = Circle::new(c, Vector3::new(1.0, 2.0, 3.0), 0.7).expect("circle");
    let mut ellipse = Ellipse::new(
        c,
        Vector3::new(1.0, 1.0, 0.0),
        Vector3::new(-1.0, 1.0, 0.0),
        3.0,
        1.1,
    )
    .expect("ellipse");
    ellipse.major_axis = odd(1.0, 1.0, 0.0);
    ellipse.range = ParameterRange {
        start: 0.4,
        end: 2.9,
    };
    let points = |k: f64| {
        vec![
            Point3::new(0.0, 0.0, k),
            Point3::new(1.0, 2.0, k),
            Point3::new(3.0, 1.0 / 3.0, k),
            Point3::new(4.0, 0.0, k),
        ]
    };
    let knots = vec![0.0, 0.0, 0.0, 0.4, 1.0, 1.0, 1.0];
    let plain = NurbsCurve::new(2, points(0.0), vec![1.0; 4], knots.clone()).expect("spline");
    let mut nearly = NurbsCurve::new(
        2,
        points(1.0),
        vec![1.0, 1.0 + 3e-13, 1.0, 1.0],
        knots.clone(),
    )
    .expect("nearly plain");
    nearly.range = part;
    let weighted =
        NurbsCurve::new(2, points(2.0), vec![1.0, 0.5, 2.0, 1.0], knots).expect("rational");
    let mut polyline = Polyline::new(points(5.0)).expect("polyline");
    polyline.range = part;
    let oval = QsicCurve::full_oval(
        Point3::ORIGIN,
        Vector3::X,
        5.0,
        Point3::ORIGIN,
        Vector3::new(0.1, 0.0, 1.0),
        2.0,
        1.0,
    )
    .expect("cylinder through cylinder");
    let ball = QsicCurve::full_oval_on_sphere(
        Point3::ORIGIN,
        5.0,
        Point3::new(0.5, 0.0, 0.0),
        Vector3::Z,
        2.0,
        -1.0,
    )
    .expect("cylinder through sphere");
    let bite = QsicCurve::sphere_bite_loop(
        Point3::ORIGIN,
        5.0,
        Point3::new(5.0, 0.0, 0.0),
        Vector3::Z,
        2.0,
        1e-6,
    )
    .expect("cylinder biting a sphere");
    let spiral = Spiral::new(
        c,
        (odd(1.0, 1.0, 0.0), odd(1.0, -1.0, 3.0)),
        (1.0 / 3.0, 0.07),
        (0.1, -1.0 / 7.0),
        (-1.3, 9.7),
    )
    .expect("spiral");
    vec![
        ("spiral", Box::new(spiral)),
        ("line over part of its range", Box::new(l)),
        ("arc read clockwise", Box::new(backwards)),
        ("arc over part of its range", Box::new(limited)),
        ("circle", Box::new(tilted)),
        ("ellipse", Box::new(ellipse)),
        ("spline", Box::new(plain)),
        ("spline of weights almost 1", Box::new(nearly)),
        ("rational spline", Box::new(weighted)),
        ("polyline", Box::new(polyline)),
        ("cylinder-cylinder branch", Box::new(oval)),
        ("cylinder-sphere branch", Box::new(ball)),
        ("cylinder-sphere bite", Box::new(bite)),
        ("swept branch", drilled::<SweptBranch>(Vector3::Z)),
        (
            "solved branch",
            drilled::<SolvedBranch>(Vector3::new(0.48, 0.0, 0.877_268_487_978_452)),
        ),
    ]
}

fn net(n: usize, m: usize) -> Vec<Vec<Point3>> {
    (0..n)
        .map(|i| {
            (0..m)
                .map(|j| Point3::new(i as f64, j as f64 / 3.0, (i * j) as f64 * 0.1))
                .collect()
        })
        .collect()
}

fn quality() -> BlendingQuality {
    BlendingQuality {
        g0_error: 1e-7,
        g1_error: 2e-7,
        g2_error: 1.0 / 3.0,
        quality_score: 0.9,
        optimization_iterations: 7,
        converged: true,
    }
}

/// Every kind of surface, by name.
pub fn surfaces() -> Vec<(&'static str, Box<dyn Surface>)> {
    let c = Point3::new(0.1, 0.2, 0.3);
    let axis = Vector3::new(1.0, 2.0, 3.0);
    let mut plane = Plane::from_point_normal(c, axis).expect("plane");
    // Turned in itself, as a sketch plane is.
    let (u, v) = (plane.u_dir, plane.v_dir);
    plane.u_dir = u * 0.6 + v * 0.8;
    plane.v_dir = v * 0.6 - u * 0.8;
    plane.bounds = Some([-1.0, 2.0, -3.0, 4.0]);
    let mut cylinder = Cylinder::new(c, axis, 2.0 / 3.0).expect("cylinder");
    cylinder.axis = odd(1.0, 2.0, 3.0);
    cylinder.height_limits = Some([0.1, 5.0]);
    cylinder.angle_limits = Some([0.2, 1.4]);
    let mut cone = Cone::new(c, axis, 0.4).expect("cone");
    cone.height_limits = Some([0.1, 5.0]);
    cone.angle_limits = Some([0.2, 1.4]);
    let mut sphere = Sphere::new(c, 4.0 / 3.0).expect("sphere");
    sphere.param_limits = Some([0.0, 1.0, 0.1, 0.9]);
    let mut torus = Torus::new(c, axis, 7.0, 1.0 / 7.0).expect("torus");
    torus.param_limits = Some([0.0, 1.0, 0.1, 0.9]);
    let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let spline = |weights: Vec<Vec<f64>>| {
        NurbsSurface::new(net(3, 3), weights, knots.clone(), knots.clone(), 2, 2).expect("spline")
    };
    let plain = spline(vec![vec![1.0; 3]; 3]);
    let nearly = spline(vec![
        vec![1.0; 3],
        vec![1.0, 1.0 - 4e-13, 1.0],
        vec![1.0; 3],
    ]);
    let weighted = spline(vec![vec![1.0; 3], vec![1.0, 0.3, 1.0], vec![1.0; 3]]);
    let arc = |z: f64| Arc::new(Point3::new(0.0, 0.0, z), Vector3::Z, 3.0, 0.0, 1.0).expect("arc");
    let turned = SurfaceOfRevolution::new(
        c,
        Vector3::Z,
        Box::new(line([2.0, 0.0, 0.0], [3.0, 0.0, 1.0])),
        2.5,
    )
    .expect("turned");
    let ruled = RuledSurface::new(
        Box::new(arc(0.0)),
        Box::new(line([5.0, 0.0, 4.0], [0.0, 5.0, 4.0])),
    );
    let (spine, one, two) = (
        line([0.0, 0.0, 0.0], [0.0, 0.0, 9.0]),
        line([1.0, 0.0, 0.0], [1.0, 0.0, 9.0]),
        line([0.0, 1.0, 0.0], [0.0, 1.0, 9.0]),
    );
    let straight = CylindricalFillet::new(
        Box::new(spine.clone()),
        1.0,
        Box::new(one.clone()),
        Box::new(two.clone()),
    )
    .expect("fillet");
    let round = ToroidalFillet {
        major_radius: 3.0,
        minor_radius: 1.0 / 3.0,
        center_curve: Box::new(arc(1.0)),
        angle_bounds: (0.1, 1.1),
        contact1: Box::new(arc(0.0)),
        contact2: Box::new(arc(2.0)),
    };
    let corner = SphericalFillet {
        center: c,
        radius: 1.0 / 3.0,
        u_bounds: (0.1, 1.1),
        v_bounds: (0.2, 1.3),
        edges: vec![Box::new(arc(0.0)), Box::new(spine.clone())],
    };
    let varying = VariableRadiusFillet {
        nurbs: weighted.clone(),
        spine: Box::new(spine.clone()),
        radius_samples: vec![1.0, 1.0 / 3.0, 2.0],
        contact1: Box::new(one.clone()),
        contact2: Box::new(two.clone()),
    };
    let flat = |z: f64| Plane::from_point_normal(Point3::new(0.0, 0.0, z), Vector3::Z).expect("p");
    let blend = G2BlendingSurface::new(
        Box::new(flat(0.0)),
        Box::new(flat(3.0)),
        Box::new(line([0.0, 0.0, 0.0], [5.0, 0.0, 0.0])),
        Box::new(line([0.0, 3.0, 3.0], [5.0, 3.0, 3.0])),
        BlendingAlgorithm::Variational,
        Tolerance::default(),
    )
    .expect("blend");
    let point = |i: usize, j: usize| Point3::new(i as f64, j as f64, (i + j) as f64 / 3.0);
    let cubic = CubicG2Blend {
        control_points: std::array::from_fn(|i| std::array::from_fn(|j| point(i, j))),
        weights: [[1.0; 4]; 4],
        param_bounds: [0.0, 1.0, 0.1, 0.9],
        boundary1_params: [0.1, 0.2],
        boundary2_params: [0.3, 0.4],
        quality_metrics: quality(),
    };
    let quartic = QuarticG2Blend {
        control_points: std::array::from_fn(|i| std::array::from_fn(|j| point(i, j))),
        weights: [[1.0; 5]; 5],
        param_bounds: [0.0, 1.0, 0.1, 0.9],
        twist_factors: [[0.25; 5]; 5],
        curvature_constraints: vec![CurvatureConstraint {
            parameter: 0.5,
            target_k1: 0.1,
            target_k2: 0.2,
            direction1: Vector3::X,
            direction2: Vector3::Y,
            weight: 1.0 / 3.0,
        }],
        quality_metrics: quality(),
    };
    let nurbs = |nurbs| Box::new(GeneralNurbsSurface { nurbs });
    let flank = Helicoid::new(
        HelicoidForm::new(
            c,
            (odd(1.0, 1.0, 0.0), odd(1.0, -1.0, 3.0)),
            1.0 / 3.0,
            -1.25 / 7.0,
        )
        .expect("form"),
        (-1.3, 50.0 / 3.0),
        (3.1, 4.0 / 1.1),
    )
    .expect("flank");
    vec![
        ("helicoid", Box::new(flank)),
        ("plane", Box::new(plane)),
        ("cylinder", Box::new(cylinder)),
        ("cone", Box::new(cone)),
        ("sphere", Box::new(sphere)),
        ("torus", Box::new(torus)),
        ("spline surface", nurbs(plain)),
        ("spline surface of weights almost 1", nurbs(nearly)),
        ("rational spline surface", nurbs(weighted)),
        ("surface of revolution", Box::new(turned)),
        ("ruled surface", Box::new(ruled)),
        ("fillet along a line", Box::new(straight)),
        ("fillet along an arc", Box::new(round)),
        ("fillet at a corner", Box::new(corner)),
        ("fillet of varying radius", Box::new(varying)),
        ("curvature-continuous blend", Box::new(blend)),
        ("cubic blend", Box::new(cubic)),
        ("quartic blend", Box::new(quartic)),
    ]
}

/// A filleted box and a second one, with everything set that can be.
pub fn model() -> BRepModel {
    let mut m = BRepModel::new();
    m.datums.seed_defaults();
    m.set_event_key(Some("event-1".to_string()));
    let one = solid_of(
        TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 20.0, 30.0)
            .expect("box"),
    );
    let edge = m.edges.iter().next().expect("edge").0;
    fillet_edges(
        &mut m,
        one,
        vec![edge],
        FilletOptions {
            fillet_type: FilletType::Constant(1.5),
            radius: 1.5,
            ..FilletOptions::default()
        },
    )
    .expect("fillet");
    let two = solid_of(
        TopologyBuilder::new(&mut m)
            .create_box_3d(1.0, 2.0, 3.0)
            .expect("box"),
    );
    for (_, c) in curves() {
        m.curves.add(c);
    }
    for (_, s) in surfaces() {
        m.surfaces.add(s);
    }
    set_topology(&mut m);
    set_solids(&mut m, one, two);
    set_side_tables(&mut m, one, two);
    m
}

fn set_topology(m: &mut BRepModel) {
    m.vertices.add_with_params(1.0, 2.0, 3.0, 0.25, 0.75);
    m.vertices
        .add_unchecked_with_tolerance(4.0, 5.0, 6.0, 0.0125);
    let pcurve = PCurve {
        face: 0,
        kind: PCurve2dKind::Line {
            start: Point2::new(0.1, 0.2),
            end: Point2::new(1.0 / 3.0, 0.4),
        },
        parameter_range: ParameterRange {
            start: 0.1,
            end: 0.9,
        },
        tolerance: 1e-5,
    };
    let spline = PCurve {
        kind: PCurve2dKind::Nurbs {
            degree: 1,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            control_points: vec![Point2::new(0.0, 0.0), Point2::new(1.0, 1.0)],
            weights: vec![1.0, 0.5],
        },
        ..pcurve.clone()
    };
    let traces = vec![
        m.pcurves.add(pcurve).expect("pcurve"),
        m.pcurves.add(spline).expect("pcurve"),
    ];
    let edge = m.edges.iter().next().expect("edge").0;
    let e = m.edges.get_mut(edge).expect("edge");
    e.tolerance = 0.003;
    e.pcurves = traces;
    e.attributes.start_continuity = Continuity::G2 {
        angle: 1.0 / 3.0,
        curvature_ratio: 1.0 / 7.0,
    };
    e.attributes.end_continuity = Continuity::G1 { angle: 1.0 / 9.0 };
    e.attributes.convexity = -1;
    e.attributes.sharpness = 0.3;
    e.attributes.weight = 0.7;
    e.attributes.user_data = Some(vec![1, 2, 3]);
    e.attributes.dihedral_angle = Some(1.0 / 3.0);
    e.attributes.manifold_kind = ManifoldKind::Manifold;

    let face = m.faces.iter().next().expect("face").0;
    let f = m.faces.get_mut(face).expect("face");
    f.tolerance = 0.004;
    f.set_uv_bounds(0.1, 0.9, 0.2, 0.8);
    f.trim_curves = vec![TrimCurve {
        curve_3d: Some(1),
        curve_2d: 2,
        t_start: 0.1,
        t_end: 0.6,
        sense: false,
    }];
    f.adjacent_faces.insert(edge, face);
    f.attributes.color = Some([0.1, 0.2, 0.3, 0.4]);
    f.attributes.layer = Some(4);
    f.attributes.selected = true;
    f.attributes.visible = false;
    f.attributes.user_data = Some(vec![9, 8]);
    f.attributes.material = Some(FaceMaterial {
        id: 3,
        roughness: 0.1,
        reflectivity: 0.2,
        properties: HashMap::from([("a".to_string(), 1.0 / 3.0), ("b".to_string(), 2.0)]),
    });
    m.cap_apex_hint
        .insert(face, Point3::new(1.0, 2.0, 1.0 / 3.0));

    // A loop of a kind nobody has decided, above and below others; a face and
    // a shell of the odd kinds, on no solid.
    let edges: Vec<_> = m.edges.iter().map(|(e, _)| e).take(4).collect();
    let mut loose = Loop::new(0, LoopType::Unknown);
    for (i, e) in edges.into_iter().enumerate() {
        loose.add_edge(e, i % 2 == 0);
    }
    loose.parent_loop = Some(0);
    let loose = m.loops.add(loose);
    m.loops.get_mut(0).expect("loop").child_loops = vec![loose];
    let odd_face = m
        .faces
        .add(Face::new(0, 0, loose, FaceOrientation::Backward));
    let mut shell = Shell::new(0, ShellType::NonManifold);
    shell.add_face(odd_face);
    shell.parent_solid = Some(0);
    m.shells.add(shell);
}

fn set_solids(m: &mut BRepModel, one: SolidId, two: SolidId) {
    // The second box is a body beside the first and, with a third shell, holds
    // a cavity: one solid of three shells.
    let peer = m.solids.get(two).expect("solid").outer_shell;
    let hollow = m.shells.add(Shell::new(0, ShellType::Closed));
    let mut whole = Solid::new(0, peer);
    whole.add_inner_shell(hollow);
    whole.name = Some("hollow".to_string());
    m.solids.add(whole);

    let s = m.solids.get_mut(one).expect("solid");
    s.peer_shells.push(peer);
    s.name = Some("bracket".to_string());
    s.parent_assembly = Some(12);
    s.attributes.color = [0.1, 0.2, 0.3, 0.4];
    s.attributes.layer = Some(2);
    s.attributes.visible = false;
    s.attributes.selected = true;
    s.attributes.selectable = false;
    s.attributes.role = SolidRole::Derived;
    s.attributes.user_data = HashMap::from([("k".to_string(), "v".to_string())]);
    s.attributes.material = Material {
        name: "Ti-6Al-4V".to_string(),
        density: 4430.0,
        youngs_modulus: 1.138e11,
        poissons_ratio: 0.342,
        thermal_expansion: 8.6e-6,
        properties: HashMap::from([("yield".to_string(), 8.8e8)]),
    };
    s.anchor.datum_id = 2;
    s.anchor.local_transform = Matrix4::from_translation(&Vector3::new(1.0 / 3.0, 0.0, 0.0));
    s.add_feature(Feature {
        id: 5,
        feature_type: FeatureType::Pocket,
        faces: vec![1, 2],
        parent: Some(4),
        parameters: HashMap::from([("depth".to_string(), 1.0 / 3.0)]),
        suppressed: true,
    });
    s.add_history(HistoryNode {
        id: 1,
        operation: "extrude".to_string(),
        inputs: vec![0],
        output: 1,
        parameters: HashMap::from([("h".to_string(), serde_json::json!({"mm": 0.1}))]),
        timestamp: std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_700),
    });
    // Ids once used and gone.
    delete_solid(m, two, false).expect("delete");
}

fn set_side_tables(m: &mut BRepModel, one: SolidId, two: SolidId) {
    m.tolerance = Tolerance::new(2e-5, 3e-4);
    m.document_unit = LengthUnit::Inch;
    m.root_counter += 3;
    m.allocation_space = Some(uuid::Uuid::from_u128(77));
    m.allocation_divergences.push(AllocationFacet {
        start: m.allocation_cursor(),
        end: m.allocation_cursor(),
        space: None,
    });
    m.sketch_planes.insert(
        "s".to_string(),
        SketchPlane::new(
            "s".to_string(),
            Point3::new(0.1, 0.2, 0.3),
            Vector3::new(1.0, 2.0, 3.0),
            12.0,
        ),
    );
    let vertex = m.vertices.iter().next().expect("vertex").0;
    m.create_datum_plane("Work".to_string(), Matrix4::IDENTITY)
        .expect("datum");
    m.create_derived_datum(
        "Corner".to_string(),
        geometry_engine::primitives::datum::DatumSource::VertexPoint { vertex },
    )
    .expect("datum");
    m.datums.set_visible(1, false);
    let pid = |s: &str| PersistentId::root(s.as_bytes());
    let (face, edge) = (
        m.faces.iter().next().expect("face").0,
        m.edges.iter().next().expect("edge").0,
    );
    m.vertex_pids.insert(vertex, pid("v"));
    m.pid_to_vertex.insert(pid("v"), vertex);
    m.edge_pids.insert(edge, pid("e"));
    m.pid_to_edge.insert(pid("e"), edge);
    m.face_pids.insert(face, pid("f"));
    m.pid_to_face.insert(pid("f"), face);
    m.solid_pids.insert(one, pid("s"));
    m.pid_to_solid.insert(pid("s"), one);
    // A name kept for a body that is gone.
    m.pid_to_solid.insert(pid("gone"), two);
    m.solid_provenance.insert(
        one,
        SolidProvenance {
            created_by: OperationKind::Imported("step".to_string()),
            inputs: vec![two],
        },
    );
    m.solid_construction.insert(
        one,
        ConstructionGeometry {
            plane_origin: Point3::new(0.1, 0.2, 0.3),
            profile_points: vec![Point3::ORIGIN, Point3::new(1.0 / 3.0, 0.0, 0.0)],
            revolution_axis: Some(Vector3::Z),
        },
    );
    let used = AssemblyOccurrence {
        source: "a.step".to_string(),
        path: vec!["top".to_string()],
        part: "bolt".to_string(),
        occurrence: Some("bolt:3".to_string()),
    };
    m.solid_occurrence.insert(one, used.clone());
    m.solid_placement
        .insert(one, Matrix4::from_translation(&Vector3::new(0.1, 0.2, 0.3)));
    m.missing_occurrences.push((used, "no shape".to_string()));
    m.gdt.attach_identified(
        "g1",
        one,
        pid("f"),
        Annotation::Dimensional(DimensionalTolerance::symmetric(10.0, 1.0 / 30.0)),
    );
    let thread = ThreadClaim::new("M8", None, Some(100.0 / 3.0)).expect("M8");
    m.gdt.attach_identified(
        "g2",
        one,
        pid("wall"),
        Annotation::Thread(thread.with_confirmed(true)),
    );
    m.gdt.attach_identified(
        "g3",
        one,
        pid("other wall"),
        Annotation::PlainHole(PlainHole { confirmed: true }),
    );
    m.gdt.set_datum(Datum::new("A", DatumKind::Plane, pid("f")));
    m.drf.insert(
        one,
        DatumReferenceFrame {
            datums: vec![Datum::new("A", DatumKind::Plane, pid("f"))],
        },
    );
    m.labels
        .attach(
            "throat",
            Label {
                target: LabelTarget::Entity {
                    kind: LabelKind::Edge,
                    pid: pid("e"),
                },
                assertion: Some(LabelAssertion::Selector(SelectorSpec::Edge(
                    EdgeSelectorSpec {
                        curve: "line".to_string(),
                        blend: "any".to_string(),
                        direction: Some([0.0, 0.0, 1.0]),
                        angle_tol_deg: 1.0,
                        extremal: "none".to_string(),
                        along: None,
                    },
                ))),
                description: Some("the narrow part".to_string()),
            },
        )
        .expect("label");
    m.labels
        .attach(
            "cut",
            Label {
                target: LabelTarget::Section(SectionPlane {
                    origin: Point3::new(0.1, 0.2, 0.3),
                    normal: Vector3::Z,
                }),
                assertion: None,
                description: None,
            },
        )
        .expect("label");
}

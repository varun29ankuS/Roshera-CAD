// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Cuts that leave something very thin, very narrow or very small: each is
//! answered, certified, and its results add up to the operands.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{boolean, GeneralBooleanError};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

type Make = Box<dyn Fn(&mut BRepModel) -> (u32, u32)>;

fn solid(id: GeometryId) -> u32 {
    match id {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn rod(m: &mut BRepModel, base: Point3, axis: Vector3, r: f64, h: f64) -> u32 {
    let made = TopologyBuilder::new(m).create_cylinder_3d(base, axis, r, h);
    solid(made.unwrap())
}

fn ball(m: &mut BRepModel, c: Point3, r: f64) -> u32 {
    solid(TopologyBuilder::new(m).create_sphere_3d(c, r).unwrap())
}

fn block(m: &mut BRepModel, lo: Point3, size: Vector3) -> u32 {
    let made = TopologyBuilder::new(m).create_box_3d(size.x, size.y, size.z);
    let id = solid(made.unwrap());
    let to = Matrix4::from_translation(&(lo + size * 0.5));
    transform_solid(m, id, to, TransformOptions::default()).unwrap();
    id
}

fn poses() -> [Matrix4; 3] {
    [
        Matrix4::IDENTITY,
        Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .unwrap(),
        Matrix4::rotation_axis(
            Point3::new(-3.0, 1.0, 2.0),
            Vector3::new(1.0, 0.4, 0.2),
            2.1,
        )
        .unwrap(),
    ]
}

/// The certified volume of `op`, `None` where the result is empty.
fn volume(
    name: &str,
    make: &Make,
    pose: Matrix4,
    op: BooleanOp,
    flip: bool,
) -> Result<Option<f64>, String> {
    let mut m = BRepModel::new();
    let (a, b) = make(&mut m);
    for id in [a, b] {
        transform_solid(&mut m, id, pose, TransformOptions::default()).unwrap();
    }
    let (a, b) = if flip { (b, a) } else { (a, b) };
    match boolean(&mut m, a, b, op, BooleanOptions::default()) {
        Ok(id) => {
            let sound = m.certify_solid(id);
            if !sound.is_sound() {
                return Err(format!("{name} {op:?}: {:?}", sound.errors));
            }
            Ok(Some(m.mass_properties_for(id).unwrap().volume))
        }
        Err(GeneralBooleanError::EmptyResult) => Ok(None),
        Err(e) => Err(format!("{name} {op:?} (flip {flip}): {e}")),
    }
}

/// Every operation of the pair is answered, and what the operands share
/// joins what each keeps: `whole` are their volumes, `shared` the volume of
/// their intersection where it is known.
fn adds_up(name: &str, make: Make, whole: (f64, f64), shared: Option<f64>) {
    let mut wrong = Vec::new();
    for (k, pose) in poses().into_iter().enumerate() {
        let name = format!("{name}, pose {k}");
        let read = |op, flip| volume(&name, &make, pose, op, flip);
        let all = [
            read(BooleanOp::Intersection, false),
            read(BooleanOp::Union, false),
            read(BooleanOp::Difference, false),
            read(BooleanOp::Difference, true),
        ];
        let refusals: Vec<String> = all.iter().filter_map(|r| r.clone().err()).collect();
        if !refusals.is_empty() {
            wrong.extend(refusals);
            continue;
        }
        let [i, u, ab, ba] = all.map(|r| r.unwrap().unwrap_or(0.0));
        let size = whole.0 + whole.1;
        for (what, got, want) in [
            ("shared", i, shared.unwrap_or(i)),
            ("union", u, size - i),
            ("first less second", ab, whole.0 - i),
            ("second less first", ba, whole.1 - i),
        ] {
            if (got - want).abs() > 1e-8 * size {
                wrong.push(format!("{name}: {what} {got}, want {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A rod that stands past a wall of the block by a few hundredths of a
/// micrometre leaves its wall at a very small angle, and still leaves it.
#[test]
fn a_rod_a_hair_past_a_blocks_wall() {
    for over in [5e-8, 1.5e-7, 2e-6] {
        adds_up(
            &format!("rod {over:e} past the wall"),
            Box::new(move |m| {
                (
                    block(m, Point3::ORIGIN, Vector3::new(20.0, 20.0, 10.0)),
                    rod(
                        m,
                        Point3::new(5.0 - over, 10.0, -1.0),
                        Vector3::Z,
                        5.0,
                        12.0,
                    ),
                )
            }),
            (4000.0, PI * 300.0),
            None,
        );
    }
}

/// A ball as wide as the rod it sits in, a thousandth of a millimetre off
/// its axis: a sliver of it stands out of the wall on one side.
#[test]
fn a_ball_as_wide_as_its_rod_a_thousandth_off_the_axis() {
    adds_up(
        "ball in rod",
        Box::new(|m| {
            (
                ball(m, Point3::new(-0.000_491_41, -0.000_870_928, 8.0), 5.0),
                rod(m, Point3::ORIGIN, Vector3::Z, 5.0, 16.0),
            )
        }),
        (4.0 / 3.0 * PI * 125.0, PI * 400.0),
        None,
    );
}

/// A ball inside a rod that touches its wall: cut out, the void meets the
/// wall at one point and still lies in the rod.
#[test]
fn a_void_that_touches_the_wall_round_it() {
    let v = 4.0 / 3.0 * PI;
    let (s, c) = 0.552_f64.sin_cos();
    adds_up(
        "ball touching from inside",
        Box::new(move |m| {
            (
                rod(m, Point3::ORIGIN, Vector3::Z, 2.0, 8.0),
                ball(m, Point3::new(-c, -s, 4.0), 1.0),
            )
        }),
        (PI * 32.0, v),
        Some(v),
    );
}

/// A cone bored to exactly where its flank meets the bore: the tip stands
/// alone on the rim of the hole.
#[test]
fn a_tip_left_standing_on_the_rim_of_the_bore() {
    let bore = PI * 2.25 * 3.0;
    adds_up(
        "bored cone",
        Box::new(|m| {
            let cone =
                TopologyBuilder::new(m).create_cone_3d(Point3::ORIGIN, Vector3::Z, 6.0, 0.0, 4.0);
            let cone = solid(cone.unwrap());
            (cone, rod(m, Point3::ORIGIN, Vector3::Z, 1.5, 3.0))
        }),
        (PI * 48.0, bore),
        Some(bore),
    );
}

/// Two crossing rods a hundredth of a millimetre thick: every tolerance is
/// large beside them, and every mesh chord must follow their size.
#[test]
fn crossing_rods_of_a_few_micrometres() {
    let (big, small) = (0.007_173_807_691_792_167, 0.005_302_471_795_810_133_5);
    adds_up(
        "tiny rods",
        Box::new(move |m| {
            let axis = Vector3::new(
                0.273_474_876_819_124_9,
                -0.910_494_512_590_441_9,
                -0.310_179_358_261_406_5,
            );
            let from = Point3::new(
                -0.002_532_118_538_179_013,
                0.007_264_384_001_161_563_5,
                0.008_785_851_568_869_818,
            );
            (
                rod(m, Point3::new(0.0, 0.0, -0.015), Vector3::Z, big, 0.03),
                rod(m, from, axis, small, 0.03),
            )
        }),
        (PI * big * big * 0.03, PI * small * small * 0.03),
        None,
    );
}

/// A rod that all but touches another's wall from inside where they cross:
/// what is left between the two cuts is a neck under a micrometre wide.
#[test]
fn a_neck_a_fraction_of_a_micrometre_wide() {
    adds_up(
        "neck",
        Box::new(|m| {
            let big = rod(
                m,
                Point3::new(
                    -3.411_439_603_718_661_4,
                    -0.198_509_088_101_030_07,
                    -1.078_545_572_049_638,
                ),
                Vector3::new(
                    0.653_804_451_894_013_1,
                    0.756_521_297_521_916_3,
                    0.014_671_914_644_147_51,
                ),
                5.0,
                10.0,
            );
            let small = rod(
                m,
                Point3::new(
                    -3.667_039_257_573_767_6,
                    6.490_134_060_737_065,
                    6.215_062_701_751_082,
                ),
                Vector3::new(
                    0.163_535_218_076_087_65,
                    -0.122_346_057_470_446_93,
                    -0.978_921_689_753_702_8,
                ),
                2.0,
                16.0,
            );
            (big, small)
        }),
        (PI * 250.0, PI * 64.0),
        None,
    );
}

/// A rod of radius `r` and height `h` placed by the frame `(x, y, z, origin)`,
/// its seam along `x`.
fn framed(m: &mut BRepModel, [x, y, z, o]: [[f64; 3]; 4], r: f64, h: f64) -> u32 {
    let id = rod(m, Point3::ORIGIN, Vector3::Z, r, h);
    let v = |[x, y, z]: [f64; 3]| Vector3::new(x, y, z);
    let to = Matrix4::from_cols(v(x), v(y), v(z), v(o));
    transform_solid(m, id, to, TransformOptions::default()).unwrap();
    id
}

/// A thin rod all but out of a thick one's side: the two curves they cross in
/// come within hundredths of a millimetre of each other, and the facets of
/// the wall and of the cut share a chord across the neck between them. The
/// chord is parted on whichever of the two faces has a facet that takes a
/// vertex.
#[test]
fn a_chord_two_faces_share_across_a_neck_is_parted() {
    let near_out = |m: &mut BRepModel| {
        let thin = [
            [
                0.9865374967272186,
                0.020280921156625185,
                0.16227276970654167,
            ],
            [0.0, -0.9922802660833668, 0.12401561813547177],
            [
                0.16353521807608765,
                -0.12234605747044693,
                -0.9789216897537028,
            ],
            [-3.6670392575737676, 6.490134060737065, 6.215062701751082],
        ];
        let thick = [
            [
                0.7566635571266592,
                -0.6536815307330432,
                -0.012677448281742599,
            ],
            [0.0, 0.019390275249758795, -0.9998119909391657],
            [0.6538044518940131, 0.7565212975219163, 0.01467191464414751],
            [
                -3.4114396037186614,
                -0.19850908801103007,
                -1.078545572049638,
            ],
        ];
        let a = framed(m, thin, 2.0, 16.0);
        (a, framed(m, thick, 5.0, 10.0))
    };
    let near_in = |m: &mut BRepModel| {
        let thick = [
            [
                0.9966096702774856,
                -0.07068459239021603,
                -0.042105266986809595,
            ],
            [0.0, -0.5117629862185543, 0.8591266763037148],
            [
                -0.08227493609478832,
                -0.8562139535976373,
                -0.5100279409554948,
            ],
            [3.3338884990799222, 0.8484728642898394, 7.516299572126451],
        ];
        let thin = [
            [0.5361347128335509, -0.33406667959611064, 0.7752154689365504],
            [0.0, 0.918357636519617, 0.3957515021400465],
            [-0.8441324361111152, -0.2121761179533002, 0.4923634077339433],
            [8.086220802517674, -0.32206707197232465, -1.0886509756290312],
        ];
        let a = framed(m, thick, 5.0, 10.0);
        (a, framed(m, thin, 2.0, 16.0))
    };
    let cases: [(&str, Make); 2] = [
        ("thin less thick", Box::new(near_out)),
        ("thick less thin", Box::new(near_in)),
    ];
    for (name, make) in &cases {
        let left = volume(name, make, Matrix4::IDENTITY, BooleanOp::Difference, false);
        let both = volume(
            name,
            make,
            Matrix4::IDENTITY,
            BooleanOp::Intersection,
            false,
        );
        let (left, both) = (left.unwrap().unwrap(), both.unwrap().unwrap());
        let whole = if *name == "thin less thick" {
            PI * 4.0 * 16.0
        } else {
            PI * 25.0 * 10.0
        };
        assert!(
            (left + both - whole).abs() < 1e-6 * whole,
            "{name}: {left} {both}"
        );
    }
}

/// A needle a few micrometres thick through a block, neither set square to
/// anything: round it there are two ways from one point of its wall, and each
/// is told from the other near that point.
#[test]
fn a_needle_through_a_block() {
    let x = [-0.42303335396830666, 0.4361953233650487, 0.7942143421676457];
    let y = [0.6201854046692885, 0.7784126974785055, -0.09717888782769477];
    let z = [-0.6606155048630911, 0.4514502323387345, -0.5998165073218529];
    let size = Vector3::new(8.275170248069974, 7.924287070394046, 6.256021688323522);
    for r in [0.0018, 0.005, 0.05] {
        let make: Make = Box::new(move |m| {
            let v = |[x, y, z]: [f64; 3]| Vector3::new(x, y, z);
            let corner = v([0.6363967135665476, -6.4074416983461475, 13.288173808444]);
            let a = block(m, Point3::ORIGIN, size);
            let to = Matrix4::from_cols(v(x), v(y), v(z), corner);
            transform_solid(m, a, to, TransformOptions::default()).unwrap();
            let foot = [1.4567006646423735, -4.66761423190274, 11.510456386753837];
            (a, framed(m, [y, z, x, foot], r, size.x + 2.0))
        });
        let section = PI * r * r;
        let name = format!("needle {r}");
        let inside = volume(
            &name,
            &make,
            Matrix4::IDENTITY,
            BooleanOp::Intersection,
            false,
        );
        let inside = inside.unwrap().unwrap();
        assert!(
            (inside / (section * size.x) - 1.0).abs() < 1e-6,
            "{name}: {inside}"
        );
        let left = volume(
            &name,
            &make,
            Matrix4::IDENTITY,
            BooleanOp::Difference,
            false,
        );
        let whole = size.x * size.y * size.z;
        let left = left.unwrap().unwrap();
        assert!(
            (left + inside - whole).abs() < 1e-9 * whole,
            "{name}: {left}"
        );
    }
}

/// Two rods drawn in space, each with its seam where its own frame puts it,
/// whose surfaces touch from inside: near the point where the cut crosses
/// itself the curve runs far for a small step of its parameter, and the
/// measure of the faces along it needs its nodes closer there.
#[test]
fn drawn_rods_whose_cut_crosses_itself_measure_whole() {
    let frame = |o: [f64; 3], x: [f64; 3], z: [f64; 3]| {
        let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
        Matrix4::from_cols(v(x), v(z).cross(&v(x)), v(z), v(o))
    };
    let drawn = [
        (
            frame(
                [
                    -3.4114396037186614,
                    -0.19850908801103007,
                    -1.078545572049638,
                ],
                [
                    0.7566635571266592,
                    -0.6536815307330432,
                    -0.012677448281742599,
                ],
                [0.6538044518940131, 0.7565212975219163, 0.01467191464414751],
            ),
            frame(
                [-3.6670392575737676, 6.490134060737065, 6.215062701751082],
                [
                    0.9865374967272186,
                    0.020280921156625185,
                    0.16227276970654167,
                ],
                [
                    0.16353521807608765,
                    -0.12234605747044693,
                    -0.9789216897537028,
                ],
            ),
        ),
        (
            frame(
                [5.218313559445395, -2.3995848854127675, -0.2118436760391429],
                [
                    0.9879841129494326,
                    -0.04316107348944336,
                    0.14840658440501078,
                ],
                [
                    -0.15455546758210376,
                    -0.27590389115648867,
                    0.9486778432561739,
                ],
            ),
            frame(
                [11.667167877871787, -8.342582587920141, 4.380874003908684],
                [
                    0.21848712953730928,
                    0.9756088559654914,
                    0.021230506076216255,
                ],
                [
                    -0.9710353162775778,
                    0.21951619567062747,
                    -0.09435599811352427,
                ],
            ),
        ),
    ];
    for (k, (at_a, at_b)) in drawn.into_iter().enumerate() {
        let measure = |op: BooleanOp| {
            let mut m = BRepModel::new();
            let a = rod(&mut m, Point3::ORIGIN, Vector3::Z, 5.0, 10.0);
            let b = rod(&mut m, Point3::ORIGIN, Vector3::Z, 2.0, 16.0);
            for (id, to) in [(a, at_a), (b, at_b)] {
                transform_solid(&mut m, id, to, TransformOptions::default()).unwrap();
            }
            let s = boolean(&mut m, a, b, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{op:?} of pair {k}: {e}"));
            m.mass_properties_for(s).unwrap().volume
        };
        let (join, common, cut) = (
            measure(BooleanOp::Union),
            measure(BooleanOp::Intersection),
            measure(BooleanOp::Difference),
        );
        let (a, b) = (250.0 * PI, 64.0 * PI);
        assert!((join + common - a - b).abs() < 1e-6, "{join} {common}");
        assert!((cut + common - a).abs() < 1e-6, "{cut} {common}");
    }
}

/// A ball in a rod of its own radius, its middle a little off the rod's axis:
/// what comes out through the rod's side is a sliver a fraction of a
/// micrometre thick, whose two walls' facets cross at every density though
/// the walls do not.
#[test]
fn a_ball_a_little_off_the_axis_of_a_rod_as_wide_leaves_a_sliver() {
    let frame = |o: [f64; 3], x: [f64; 3], z: [f64; 3]| {
        let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
        Matrix4::from_cols(v(x), v(z).cross(&v(x)), v(z), v(o))
    };
    let z = [0.7026533841195896, -0.5902609377885796, -0.3973288903493368];
    let at_a = frame(
        [-1.3573101299913493, 4.087240276532929, -3.3119966567595416],
        [
            -0.12077296087281586,
            0.45137157013947504,
            -0.884125329120164,
        ],
        z,
    );
    let at_b = frame(
        [-6.978657975908939, 8.809779150411705, -0.13424965929396704],
        [0.7115323055106412, 0.5828953123261178, 0.39237078520571467],
        z,
    );
    let measure = |flip: bool, op: BooleanOp| {
        let mut m = BRepModel::new();
        let a = ball(&mut m, Point3::ORIGIN, 5.0);
        let b = rod(&mut m, Point3::ORIGIN, Vector3::Z, 5.0, 16.0);
        for (id, to) in [(a, at_a), (b, at_b)] {
            transform_solid(&mut m, id, to, TransformOptions::default()).unwrap();
        }
        let (a, b) = if flip { (b, a) } else { (a, b) };
        let s = boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?}, flipped {flip}: {e}"));
        m.mass_properties_for(s).unwrap().volume
    };
    let join = measure(false, BooleanOp::Union);
    let common = measure(false, BooleanOp::Intersection);
    let sliver = measure(false, BooleanOp::Difference);
    let rest = measure(true, BooleanOp::Difference);
    let (a, b) = (500.0 / 3.0 * PI, 400.0 * PI);
    assert!((join + common - a - b).abs() < 1e-6, "{join} {common}");
    assert!((sliver + common - a).abs() < 1e-6, "{sliver} {common}");
    assert!((rest + common - b).abs() < 1e-6, "{rest} {common}");
    assert!((1e-3..1.3e-3).contains(&sliver), "{sliver}");
}

/// Rods of a few micrometres: their meshes are as fine for their size as a
/// big part's, or the facets of a rim no longer than the certificate's chord
/// fall in on one another.
#[test]
fn rods_a_few_micrometres_wide_are_cut_and_joined() {
    let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
    let (x, z) = (
        [0.9618791461242749, 0.25886555049919935, 0.08818806617667722],
        [0.2734748768191249, -0.9104945125904419, -0.3101793582614065],
    );
    let o = [
        -0.002532118538179013,
        0.0072643840011615635,
        0.008785851568869818,
    ];
    let at = Matrix4::from_cols(v(x), v(z).cross(&v(x)), v(z), v(o));
    let (big, small, long) = (0.007173807691792167, 0.0053024717958101335, 0.03);
    let measure = |op: BooleanOp| {
        let mut m = BRepModel::new();
        let a = rod(
            &mut m,
            Point3::new(0.0, 0.0, -0.5 * long),
            Vector3::Z,
            big,
            long,
        );
        let b = rod(&mut m, Point3::ORIGIN, Vector3::Z, small, long);
        transform_solid(&mut m, b, at, TransformOptions::default()).unwrap();
        let s = boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?}: {e}"));
        m.mass_properties_for(s).unwrap().volume
    };
    let (join, common, cut) = (
        measure(BooleanOp::Union),
        measure(BooleanOp::Intersection),
        measure(BooleanOp::Difference),
    );
    let (a, b) = (PI * big * big * long, PI * small * small * long);
    assert!((join + common - a - b).abs() < 1e-6 * a, "{join} {common}");
    assert!((cut + common - a).abs() < 1e-6 * a, "{cut} {common}");
}

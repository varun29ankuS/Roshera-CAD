//! Files that are cut off, broken or made to mislead: each is refused in
//! words. None stops the program, takes memory for what it only claims to
//! hold, or opens as something its owner did not write.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use export_engine::formats::ros::{
    export_brep_to_ros, import_ros_bytes, RosExportOptions, RosExportPayload, RosSignatureVerdict,
};
use export_engine::formats::ros_geometry::{
    curve_rows::CurveRow, rows::ModelRows, surface_rows::SurfaceRow, RosGeometry, GEOMETRY_VERSION,
};
use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
use uuid::Uuid;

#[path = "support/ros_chunks.rs"]
mod ros_chunks;
use ros_chunks::{put_together, taken_apart, Chunks};

#[path = "support/everything.rs"]
mod everything;

const PASSWORD: &str = "a test password";

fn block(size: f64) -> BRepModel {
    let mut m = BRepModel::new();
    TopologyBuilder::new(&mut m)
        .create_box_3d(size, 20.0, 30.0)
        .expect("box");
    m
}

fn file_of(m: &BRepModel, options: RosExportOptions) -> Vec<u8> {
    let dir = tempfile::tempdir().expect("dir");
    let at = dir.path().join("m.ros");
    let payload = RosExportPayload {
        model: m,
        history: None,
        aipr: None,
    };
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(export_brep_to_ros(payload, &at, options))
        .expect("saved");
    std::fs::read(&at).expect("read")
}

fn plain() -> Vec<u8> {
    file_of(&block(10.0), RosExportOptions::default())
}

fn at(chunks: &Chunks, name: &[u8; 4]) -> usize {
    let found = chunks.iter().position(|(e, _)| e.chunk_type == *name);
    found.expect("chunk")
}

fn open(bytes: Vec<u8>, password: Option<&str>) -> Result<BRepModel, String> {
    import_ros_bytes(bytes, password)
        .and_then(|f| f.into_model())
        .map_err(|e| e.to_string())
}

#[track_caller]
fn refused(bytes: Vec<u8>, password: Option<&str>, says: &str) {
    match open(bytes, password) {
        Ok(_) => panic!("opened, not refused with '{says}'"),
        Err(why) => assert!(why.contains(says), "refused, but with: {why}"),
    }
}

/// The plain file with its chunks changed.
fn changed(change: impl FnOnce(&mut Chunks)) -> Vec<u8> {
    let (header, mut chunks) = taken_apart(&plain());
    change(&mut chunks);
    put_together(header, chunks)
}

/// The plain file with the rows of its geometry changed.
fn with_rows(change: impl FnOnce(&mut ModelRows)) -> Vec<u8> {
    changed(|chunks| {
        let g = at(chunks, b"GEOM");
        let read = RosGeometry::decode(GEOMETRY_VERSION, &chunks[g].1).expect("rows");
        let RosGeometry::Rows(mut rows) = read else {
            panic!("rows of this version");
        };
        change(&mut rows);
        chunks[g].1 = rmp_serde::to_vec_named(&rows).expect("bytes");
    })
}

fn id(n: u64) -> Uuid {
    let mut b = *b"ROSHERA\0\0\0\0\0\0\0\0\0";
    b[8..].copy_from_slice(&n.to_le_bytes());
    Uuid::from_bytes(b)
}

/// The helpers make a file that opens: what the others refuse, they refuse for
/// their own change.
#[test]
fn a_file_taken_apart_and_put_together_opens() {
    assert!(open(changed(|_| ()), None).is_ok());
    assert!(open(with_rows(|_| ()), None).is_ok());
}

#[test]
fn a_file_cut_off_anywhere_is_refused() {
    let whole = plain();
    for n in (0..whole.len())
        .step_by(7)
        .chain(whole.len() - 200..whole.len())
    {
        assert!(open(whole[..n].to_vec(), None).is_err(), "cut at {n}");
    }
}

#[test]
fn geometry_with_any_byte_changed_never_stops_the_program() {
    let (header, chunks) = taken_apart(&plain());
    let g = at(&chunks, b"GEOM");
    for i in (0..chunks[g].1.len()).step_by(3) {
        for new in [0x00, 0x7f, 0x91, 0xc1, 0xdd, 0xff] {
            let mut bad = chunks.clone();
            bad[g].1[i] = new;
            // Another model or a refusal; a panic fails the test here.
            let _ = open(put_together(header.clone(), bad), None);
        }
    }
}

#[test]
fn a_part_of_a_solid_that_is_not_in_the_file_is_refused() {
    refused(
        with_rows(|r| r.edges[0].1.start_vertex = id(5000)),
        None,
        "vertex 5000",
    );
    refused(
        with_rows(|r| r.edges[0].1.curve = id(5000)),
        None,
        "curve 5000",
    );
    refused(
        with_rows(|r| r.faces[0].1.surface = id(5000)),
        None,
        "surface 5000",
    );
    refused(
        with_rows(|r| r.shells[0].1.faces[0] = id(5000)),
        None,
        "face 5000",
    );
    refused(
        with_rows(|r| r.solids[0].1.shells[0] = id(5000)),
        None,
        "shell 5000",
    );
    refused(
        with_rows(|r| {
            r.loops[0].1.orientations.pop();
        }),
        None,
        "directions",
    );
    refused(
        with_rows(|r| r.edges[0].1.curve = Uuid::nil()),
        None,
        "names no entity",
    );
}

/// A solid of the old kind of file that cannot be built whole used to come
/// back with the part left out.
#[test]
fn an_old_file_with_a_part_missing_is_refused_too() {
    let old = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ros_v1/box.ros");
    let old = std::fs::read(old).expect("fixture");
    let (header, mut chunks) = taken_apart(&old);
    let g = at(&chunks, b"GEOM");
    let key = b"start_vertex";
    let data = &mut chunks[g].1;
    let place = data.windows(key.len()).position(|w| w == key).expect("key");
    // The key, two bytes of length, eight of name, then the id.
    data[place + key.len() + 2 + 8] = 200;
    refused(put_together(header, chunks), None, "cannot be built whole");
}

#[test]
fn an_id_that_would_take_all_the_memory_is_refused() {
    let big = 4_000_000_000;
    refused(
        with_rows(|r| r.state.next_ids.faces = big),
        None,
        "room for",
    );
    refused(
        with_rows(|r| r.state.next_ids.vertices = big),
        None,
        "room for",
    );
    refused(
        with_rows(|r| r.faces[5].0 = id(big.into())),
        None,
        "out of order",
    );
}

#[test]
fn numbers_that_are_no_number_and_no_size_are_refused() {
    refused(
        with_rows(|r| r.vertices[0].1.position[0] = f64::NAN),
        None,
        "not finite",
    );
    refused(
        with_rows(|r| r.edges[0].1.range[1] = f64::INFINITY),
        None,
        "not finite",
    );
    refused(
        with_rows(|r| r.vertices[0].1.tolerance = -1.0),
        None,
        "tolerance of -1",
    );
    refused(
        with_rows(|r| r.state.tolerance[0] = 0.0),
        None,
        "tolerance of 0",
    );
}

#[test]
fn values_nested_without_end_are_refused() {
    let deep = changed(|chunks| {
        let g = at(chunks, b"GEOM");
        let key = b"properties";
        let data = &mut chunks[g].1;
        // The model's own, which may hold anything.
        let from = data.windows(8).position(|w| w == b"metadata").expect("key");
        let own = data[from..].windows(key.len()).position(|w| w == key);
        let after = from + own.expect("key") + key.len();
        let mut nest = vec![0x81, 0xa1, b'a'];
        nest.extend(vec![0x91; 500_000]);
        nest.push(0xc0);
        data.splice(after..after + 1, nest);
    });
    refused(deep, None, "depth");
}

#[test]
fn a_list_said_to_be_endless_is_refused() {
    let long = changed(|chunks| {
        let g = at(chunks, b"GEOM");
        let data = &mut chunks[g].1;
        let after = data.windows(8).position(|w| w == b"vertices").expect("key") + 8;
        data.splice(after..after + 1, [0xdd, 0xff, 0xff, 0xff, 0xff]);
    });
    assert!(open(long, None).is_err());
}

/// Of two geometry chunks the reader took the first and said nothing.
#[test]
fn a_second_chunk_of_the_same_kind_is_refused() {
    let twice = changed(|chunks| {
        let g = at(chunks, b"GEOM");
        chunks.push(chunks[g].clone());
    });
    refused(twice, None, "second chunk");
}

#[test]
fn a_chunk_this_program_does_not_know_is_refused() {
    let strange = changed(|chunks| {
        let g = at(chunks, b"GEOM");
        let mut more = chunks[g].clone();
        more.0.chunk_type = *b"ZZZZ";
        chunks.push(more);
    });
    refused(strange, None, "ZZZZ");
}

#[test]
fn a_later_version_of_a_chunk_is_refused() {
    for name in [b"META", b"HIST", b"PROV", b"GEOM"] {
        let later = changed(|chunks| {
            let c = at(chunks, name);
            chunks[c].0.version = 9;
        });
        refused(later, None, "version 9");
    }
    let later = changed(|chunks| {
        let h = at(chunks, b"HIST");
        let key = b"schema_version";
        let data = &mut chunks[h].1;
        let after = data.windows(key.len()).position(|w| w == key).expect("key") + key.len();
        data[after] = 9;
    });
    refused(later, None, "history is of version 9");
}

/// A field added by a later writer is refused, not left out quietly.
#[test]
fn a_field_this_program_does_not_know_is_refused() {
    let more = changed(|chunks| {
        let g = at(chunks, b"GEOM");
        let data = &mut chunks[g].1;
        let key = b"parent_solid";
        if let Some(p) = data.windows(key.len()).position(|w| w == key) {
            data[p] = b'x';
        } else {
            let p = data
                .windows(9)
                .position(|w| w == b"is_closed")
                .expect("key");
            data[p] = b'x';
        }
    });
    refused(more, None, "unknown field");
}

#[test]
fn a_chunk_placed_past_the_end_of_all_numbers_is_refused() {
    let mut bytes = plain();
    let (_, chunks) = taken_apart(&bytes);
    let from = bytes.len() - 2 * 96;
    let far = chunks[chunks.len() - 2..].iter().flat_map(|(e, _)| {
        let mut e = e.clone();
        e.offset = u64::MAX - 3;
        e.to_bytes().expect("entry")
    });
    let far: Vec<u8> = far.collect();
    bytes.splice(from.., far);
    refused(bytes, None, "largest offset");
}

#[test]
fn geometry_taken_out_of_a_file_is_noticed() {
    let without = changed(|chunks| {
        let g = at(chunks, b"GEOM");
        chunks.remove(g);
    });
    refused(without, None, "taken out");
}

/// Someone without the password puts their own geometry into an encrypted
/// file, marked as not encrypted. It used to open as the owner's.
#[test]
fn a_plain_chunk_in_an_encrypted_file_is_refused() {
    let owners = file_of(
        &block(10.0),
        RosExportOptions {
            password: Some(PASSWORD.into()),
            ..Default::default()
        },
    );
    let (header, chunks) = taken_apart(&owners);
    assert!(open(put_together(header.clone(), chunks.clone()), Some(PASSWORD)).is_ok());
    let (_, theirs) = taken_apart(&file_of(&block(99.0), RosExportOptions::default()));
    let (g, t) = (at(&chunks, b"GEOM"), at(&theirs, b"GEOM"));
    for (encrypted, enc_algo) in [(false, 0), (true, 0), (false, 1)] {
        let mut mixed = chunks.clone();
        mixed[g] = theirs[t].clone();
        mixed[g].0.encrypted = encrypted;
        mixed[g].0.enc_algo = enc_algo;
        let mixed = put_together(header.clone(), mixed);
        refused(mixed, Some(PASSWORD), "not written with the rest");
    }
}

/// Someone without the password puts a whole file of their own in place of an
/// encrypted one. Who gives a password expects a file only its holders could
/// write; a file that needs none is not that file. It used to open.
#[test]
fn a_plain_file_opened_with_a_password_is_refused() {
    let theirs = file_of(&block(99.0), RosExportOptions::default());
    assert!(open(theirs.clone(), None).is_ok());
    refused(theirs, Some(PASSWORD), "is not encrypted");
}

/// Under a public key of low order (here the neutral point) one signature is
/// good for every file, so it says nothing of who signed this one.
#[test]
fn a_signature_that_is_good_for_any_file_is_not_verified() {
    let signed = file_of(
        &block(10.0),
        RosExportOptions {
            sign: true,
            signing_key: Some([7; 32]),
            ..Default::default()
        },
    );
    let (header, mut chunks) = taken_apart(&signed);
    let s = at(&chunks, b"SIGN");
    let mut neutral = [0u8; 32];
    neutral[0] = 1;
    let mut record = ros_format::signature::SignatureChunk::deserialize(&chunks[s].1)
        .expect("signature")
        .signer;
    record.public_key = neutral.to_vec();
    // R is the neutral point and S is 0: S*B = R + k*A for every k.
    record.signature = [neutral, [0; 32]].concat();
    record.metadata.signer_id = ros_format::util::sha256(&neutral)[..16]
        .try_into()
        .expect("16 bytes");
    chunks[s].1 = ros_format::signature::SignatureChunk::new(record).serialize();
    let file = import_ros_bytes(put_together(header, chunks), None).expect("reads");
    assert!(
        !matches!(file.signature, RosSignatureVerdict::Verified { .. }),
        "{:?}",
        file.signature
    );
}

/// A file holding the cut curve named `kind`.
fn with_cut_curve(kind: &str) -> Vec<u8> {
    let mut m = block(10.0);
    let (_, curve) = everything::curves()
        .into_iter()
        .find(|(name, _)| *name == kind)
        .expect("a curve of the kind");
    m.curves.add(curve);
    file_of(&m, RosExportOptions::default())
}

/// `file` with the number `at` of its last curve put through `change`.
fn curve_changed(file: &[u8], at: &str, change: impl Fn(f64) -> f64) -> Vec<u8> {
    let (header, mut chunks) = taken_apart(file);
    let g = self::at(&chunks, b"GEOM");
    let read = RosGeometry::decode(GEOMETRY_VERSION, &chunks[g].1).expect("rows");
    let RosGeometry::Rows(mut rows) = read else {
        panic!("rows of this version");
    };
    let row = &mut rows.curves.last_mut().expect("the curve").1;
    let mut value = serde_json::to_value(&*row).expect("a value");
    let number = value.pointer_mut(at).unwrap_or_else(|| panic!("no {at}"));
    let was = number.as_f64().expect("a number");
    *number = serde_json::json!(change(was));
    *row = serde_json::from_value(value).expect("a row");
    chunks[g].1 = rmp_serde::to_vec_named(&rows).expect("bytes");
    put_together(header, chunks)
}

/// What a cut leaves is proved again when it is opened: a curve moved off its
/// surfaces, or said to be proved closer than it is, does not open.
#[test]
fn a_cut_curve_changed_by_hand_is_refused() {
    type Change = (&'static str, fn(f64) -> f64);
    let solved: [Change; 7] = [
        ("/Solved/stations/2/at/x", |x| x + 1e-4),
        ("/Solved/stations/2/along/y", |y| y + 1e-4),
        ("/Solved/spans/1/tube", |t| t * 0.5),
        ("/Solved/spans/1/stiff", |s| s * 0.5),
        ("/Solved/knots/1", |k| k * 1.01),
        // Little enough to be taken for rounding, and yet a jump in the curve.
        ("/Solved/knots/1", |k| k * (1.0 + 5e-7)),
        ("/Solved/surfaces/1/Cylinder/radius", |r| r + 1e-4),
    ];
    let swept: [Change; 3] = [
        ("/Swept/surfaces/1/Cylinder/radius", |r| r + 1e-4),
        ("/Swept/sheet", |s| s * 0.5),
        ("/Swept/bend", |b| b + 1.0),
    ];
    let kinds: [(&str, &[Change], &str); 2] = [
        ("solved branch", &solved, "a solved curve is not proved"),
        ("swept branch", &swept, "does not lie on them"),
    ];
    for (kind, changes, says) in kinds {
        let file = with_cut_curve(kind);
        for (at, change) in changes {
            open(curve_changed(&file, at, |x| x), None).expect("left as it was, it opens");
            match open(curve_changed(&file, at, change), None) {
                Ok(_) => panic!("{at} changed, and it opened"),
                Err(why) => assert!(why.contains(says), "{at}: {why}"),
            }
        }
    }
}

/// The plain file with one more surface, of the kind named.
fn with_surface(kind: &str) -> Vec<u8> {
    let mut m = block(10.0);
    let (_, surface) = everything::surfaces()
        .into_iter()
        .find(|(name, _)| *name == kind)
        .unwrap_or_else(|| panic!("no {kind}"));
    m.surfaces.add(surface);
    file_of(&m, RosExportOptions::default())
}

/// `file` with the last surface put through `change`.
fn surface_changed(file: &[u8], change: impl FnOnce(&mut SurfaceRow)) -> Vec<u8> {
    let (header, mut chunks) = taken_apart(file);
    let g = at(&chunks, b"GEOM");
    let read = RosGeometry::decode(GEOMETRY_VERSION, &chunks[g].1).expect("rows");
    let RosGeometry::Rows(mut rows) = read else {
        panic!("rows of this version");
    };
    change(&mut rows.surfaces.last_mut().expect("the surface").1);
    chunks[g].1 = rmp_serde::to_vec_named(&rows).expect("bytes");
    put_together(header, chunks)
}

/// The kernel holds a parameter between the first and the last of its range,
/// which stops the program where the last comes first.
#[test]
fn a_range_that_runs_back_is_refused() {
    let line = with_rows(|r| {
        let CurveRow::Line { range, .. } = &mut r.curves[0].1 else {
            panic!("a line");
        };
        *range = Some([1.0, 0.0]);
    });
    refused(line, None, "runs from 1 back to 0");
    for kind in ["cubic blend", "quartic blend"] {
        for (i, j) in [(0, 1), (2, 3)] {
            let blend = surface_changed(&with_surface(kind), |s| match s {
                SurfaceRow::CubicBlend(b) => b.param_bounds.swap(i, j),
                SurfaceRow::QuarticBlend(b) => b.param_bounds.swap(i, j),
                other => panic!("{other:?}"),
            });
            refused(blend, None, "a blend runs from");
        }
    }
    let limits = surface_changed(&with_surface("cylinder"), |s| {
        let SurfaceRow::Cylinder { height_limits, .. } = s else {
            panic!("a cylinder");
        };
        height_limits.as_mut().expect("limits").reverse();
    });
    refused(limits, None, "a cylinder runs from");
}

/// The kernel reads distances along directions as they are.
#[test]
fn a_direction_not_of_length_one_or_not_square_is_refused() {
    let longer = |by: f64| {
        with_rows(move |r| {
            let SurfaceRow::Plane { normal, .. } = &mut r.surfaces[0].1 else {
                panic!("a plane");
            };
            normal.iter_mut().for_each(|x| *x *= by);
        })
    };
    refused(longer(1.0 + 1e-7), None, "not of length one");
    refused(longer(2.0), None, "not of length one");
    open(longer(1.0 + 1e-12), None).expect("a rounding away, it opens");
    let leaning = with_rows(|r| {
        let SurfaceRow::Plane { u_dir, v_dir, .. } = &mut r.surfaces[0].1 else {
            panic!("a plane");
        };
        *v_dir = *u_dir;
    });
    refused(leaning, None, "not square");
}

#[test]
fn a_circle_that_does_not_go_round_is_refused() {
    let part = |by: f64| {
        with_rows(move |r| {
            r.curves[0].1 = CurveRow::Circle {
                center: [0.0; 3],
                normal: [0.0, 0.0, 1.0],
                radius: 2.0,
                reference: [1.0, 0.0, 0.0],
                x_axis: None,
                start_angle: None,
                sweep: Some(by),
                range: None,
            };
        })
    };
    refused(part(1.0), None, "a circle goes round by 1, not once");
    open(part(-std::f64::consts::TAU), None).expect("the other way round is a circle");
}

#[test]
fn a_file_with_no_ids_left_for_solids_is_refused() {
    refused(
        with_rows(|r| r.state.next_ids.solids = u32::MAX),
        None,
        "no room for solids",
    );
}

//! A solid put into a model that already holds others keeps what it carries:
//! its look and material, the tolerances and names of its parts. Two copies of
//! one part never share a name. And a file on disk is replaced whole or left.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/everything.rs"]
mod everything;

use everything::solid_of;
use export_engine::formats::ros::{export_brep_to_ros, RosExportOptions, RosExportPayload};
use export_engine::formats::step::merge_solids_into;
use geometry_engine::primitives::persistent_id::PersistentId;
use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
use std::collections::BTreeSet;

fn a_box() -> BRepModel {
    let mut m = BRepModel::new();
    m.set_event_key(Some("box".to_string()));
    let b = TopologyBuilder::new(&mut m).create_box_3d(7.0, 8.0, 9.0);
    solid_of(b.expect("box"));
    m
}

#[test]
fn a_spliced_solid_keeps_what_it_carries() {
    let src = everything::model();
    let mut dst = a_box();
    merge_solids_into(&mut dst, &src);
    let named = |m: &BRepModel| {
        let (_, s) = m
            .solids
            .iter()
            .find(|(_, s)| s.name.as_deref() == Some("bracket"))
            .expect("the bracket");
        (s.id, s.clone())
    };
    let ((was_id, was), (id, is)) = (named(&src), named(&dst));
    assert_eq!(
        format!("{:?}", is.attributes.material.name),
        "\"Ti-6Al-4V\"",
        "material"
    );
    assert_eq!(is.attributes.color, was.attributes.color, "colour");
    assert_eq!(is.attributes.user_data, was.attributes.user_data);
    assert_eq!(is.stored_features().len(), was.stored_features().len());
    assert_eq!(is.get_history().len(), was.get_history().len());
    let (blends, blended) = (is.stored_blends(), was.stored_blends());
    assert!(!blended.faces.is_empty(), "the bracket has a fillet");
    assert_eq!(blends.faces.len(), blended.faces.len(), "blend faces");
    assert!(dst.solid_construction.contains_key(&id));
    assert!(src.solid_construction.contains_key(&was_id));

    let tolerances = |m: &BRepModel| {
        let faces = m.faces.iter().filter(|(_, f)| f.tolerance == 0.004);
        faces
            .map(|(id, f)| {
                let hint = m.cap_apex_hint.contains_key(&id);
                (f.attributes.color, f.attributes.layer, hint)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        tolerances(&dst),
        vec![(Some([0.1, 0.2, 0.3, 0.4]), Some(4), true)]
    );
    assert_eq!(tolerances(&dst), tolerances(&src));
    let marked = |m: &BRepModel| {
        let edges = m.edges.iter();
        edges
            .filter(|(_, e)| e.attributes.user_data == Some(vec![1, 2, 3]))
            .map(|(_, e)| (e.tolerance, e.attributes.dihedral_angle))
            .collect::<Vec<_>>()
    };
    assert_eq!(marked(&dst), vec![(0.003, Some(1.0 / 3.0))]);
}

#[test]
fn spliced_parts_keep_their_names_and_two_copies_never_share_one() {
    // Two boxes made in one step after another: every name in the file is one
    // the spliced parts have, the second box's too.
    let mut src = a_box();
    src.set_event_key(Some("second".to_string()));
    let b = TopologyBuilder::new(&mut src).create_box_3d(1.0, 2.0, 3.0);
    solid_of(b.expect("box"));
    // The builder names edges; an operation names corners too.
    let corners: Vec<_> = src.vertices.iter().map(|(v, _)| v).collect();
    for v in corners {
        src.set_vertex_pid(v, PersistentId::root(format!("corner {v}").as_bytes()));
    }
    let names = |m: &BRepModel| {
        let edges = m.edges.iter().filter_map(|(e, _)| m.edge_pid(e));
        let points = m.vertices.iter();
        let points = points.filter_map(|(v, _)| m.vertex_pids.get(&v).copied());
        edges.chain(points).collect::<Vec<_>>()
    };
    let given: BTreeSet<_> = names(&src).into_iter().collect();
    assert_eq!(given.len(), 2 * (12 + 8), "every edge and corner is named");

    let mut dst = BRepModel::new();
    merge_solids_into(&mut dst, &src);
    let once: BTreeSet<_> = names(&dst).into_iter().collect();
    assert_eq!(once, given, "the names the parts had");
    merge_solids_into(&mut dst, &src);
    let twice = names(&dst);
    let distinct: BTreeSet<_> = twice.iter().copied().collect();
    assert_eq!(twice.len(), distinct.len(), "one name on two parts");
    assert_eq!(distinct.len(), 2 * given.len());
}

#[test]
fn a_file_that_cannot_be_replaced_leaves_nothing_behind() {
    let dir = tempfile::tempdir().expect("dir");
    // A folder stands where the file should go.
    let at = dir.path().join("taken.ros");
    std::fs::create_dir(&at).expect("folder");
    std::fs::write(at.join("inside"), b"kept").expect("file");
    let m = a_box();
    let save = |at: &std::path::Path| {
        let payload = RosExportPayload {
            model: &m,
            history: None,
            aipr: None,
        };
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(export_brep_to_ros(payload, at, RosExportOptions::default()))
    };
    assert!(save(&at).is_err());
    assert_eq!(std::fs::read(at.join("inside")).expect("kept"), b"kept");
    let good = dir.path().join("good.ros");
    let size = save(&good).expect("saved").file_size;
    assert_eq!(std::fs::metadata(&good).expect("file").len(), size);
    save(&good).expect("saved over itself");
    let left = std::fs::read_dir(dir.path()).expect("folder").count();
    assert_eq!(left, 2, "a part-written file was left");
}

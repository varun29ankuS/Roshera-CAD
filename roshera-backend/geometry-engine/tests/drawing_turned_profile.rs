// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A turned part's profile is fully stated: every diameter and every
//! shoulder of its meridian, a cone's two ends included.
//!
//! Found 2026-12-02 on an EN 1092-1 DN100 PN16 weld-neck flange exported
//! from FreeCAD as STEP and drawn by the automatic sheet: the hub's taper
//! carried its angle and the Ø114.3 of the weld end, but neither the Ø131
//! where it leaves the plate nor the 48 where it meets the weld end -- and
//! the certificate said complete. A STEP cone is an unbounded surface (the
//! file gives a radius and a semi-angle, never a height), so the dimension
//! table read the frustum's ends off a height it did not have.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::revolve::{revolve_meridian, RevolveOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::Cone;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use geometry_engine::readable::dimensions::extract_dimensions;

/// Every face of `s`.
fn solid_faces(m: &BRepModel, s: SolidId) -> Vec<u32> {
    let solid = m.solids.get(s).expect("solid");
    let mut shells = vec![solid.outer_shell];
    shells.extend_from_slice(&solid.inner_shells);
    shells.extend_from_slice(&solid.peer_shells);
    let mut out = Vec::new();
    for sh in shells {
        if let Some(shell) = m.shells.get(sh) {
            out.extend(shell.faces.iter().copied());
        }
    }
    out
}

/// EN 1092-1 DN100 PN16 weld neck, axis Z, the raised face at z = 0: raised
/// face Ø158 x 2, plate Ø220 to z = 22, the hub tapering from Ø131 at the
/// plate to Ø114.3 at z = 48, the weld end Ø114.3 to z = 54, the Ø107.1 bore
/// through; 8 x Ø18 THRU on PCD 180, the first at 22.5 deg.
fn dn100_weld_neck() -> (BRepModel, SolidId) {
    dn100(true, 48.0)
}

/// The DN100 weld neck, its bolt holes drilled or not, its taper ending at
/// `z_taper`: the same faces, by the same ids, wherever the taper ends.
fn dn100(holes: bool, z_taper: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let (r_bore, r_rf, r_od) = (107.1 / 2.0, 158.0 / 2.0, 220.0 / 2.0);
    let (r_hub, r_weld) = (131.0 / 2.0, 114.3 / 2.0);
    let meridian = [
        (r_bore, 0.0),
        (r_rf, 0.0),
        (r_rf, 2.0),
        (r_od, 2.0),
        (r_od, 22.0),
        (r_hub, 22.0),
        (r_weld, z_taper),
        (r_weld, 54.0),
        (r_bore, 54.0),
    ];
    let opts = RevolveOptions {
        axis_origin: Point3::new(0.0, 0.0, 0.0),
        axis_direction: Vector3::new(0.0, 0.0, 1.0),
        angle: std::f64::consts::TAU,
        segments: 96,
        ..Default::default()
    };
    let mut s = revolve_meridian(&mut m, &meridian, opts).expect("revolve the weld neck");
    for k in 0..(if holes { 8 } else { 0 }) {
        let a = (22.5 + 45.0 * k as f64).to_radians();
        let hole = match TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(90.0 * a.cos(), 90.0 * a.sin(), -1.0),
                Vector3::Z,
                9.0,
                30.0,
            )
            .expect("bolt hole")
        {
            GeometryId::Solid(h) => h,
            o => panic!("{o:?}"),
        };
        s = boolean_operation(
            &mut m,
            s,
            hole,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("drill a bolt hole");
    }
    (m, s)
}

/// Every cone of `s` made unbounded, as a STEP file states it: apex, axis and
/// half-angle, no height (`CONICAL_SURFACE` carries a radius and a
/// semi-angle; the importer builds `Cone::new`). The faces' trim edges are
/// untouched.
fn as_imported_from_step(m: &mut BRepModel, s: SolidId) {
    for f in solid_faces(m, s) {
        let sid = m.faces.get(f).expect("face").surface_id;
        let cone = m
            .surfaces
            .get(sid)
            .and_then(|surf| surf.as_any().downcast_ref::<Cone>())
            .copied();
        if let Some(mut c) = cone {
            c.height_limits = None;
            m.surfaces.replace(sid, Box::new(c));
        }
    }
}

/// The hub's taper: the one cone face of the weld neck.
fn hub_cone(m: &BRepModel, s: SolidId) -> u32 {
    let cones: Vec<u32> = attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .filter(|n| matches!(n.geometry, FaceGeometry::Cone { .. }))
        .map(|n| n.face)
        .collect();
    assert_eq!(cones.len(), 1, "fixture: one cone, the hub's taper");
    cones[0]
}

/// The diameters the dimension table states on `face`, ascending.
fn diameters_on(m: &BRepModel, s: SolidId, face: u32) -> Vec<f64> {
    let mut v: Vec<f64> = extract_dimensions(m, s)
        .iter()
        .filter(|d| d.kind == "diameter" && d.entities == vec![face])
        .map(|d| (d.value * 1000.0).round() / 1000.0)
        .collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v
}

/// The dimension table states a frustum's end diameters from the face's own
/// trim edges, whether or not the surface carries a height -- each end once:
/// the hub's Ø131 is the cone's own, and its Ø114.3 is the circle where the
/// cone meets the weld end, a cylinder of that size whose own row states it.
/// The kernel's revolved hub and the same hub as a STEP file read alike.
///
/// RED before the cone's ends were read off its trim edges: the imported cone
/// had no height, so neither end had a row (the hub kept only its angle).
/// RED before an end a cylinder borders was left to the cylinder: the hub
/// stated Ø114.3 a second time, and every blind hole's drill point stated its
/// hole's Ø again (49 unplaced "Ø12" on CADGenBench part 120, 12-03).
///
/// Mutations: read the large end off `height_limits` only -> the imported
/// hub states no diameter -> RED; state both ends whatever borders them ->
/// [114.3, 131] on the hub -> RED.
#[test]
fn a_cone_from_a_step_file_states_each_end_diameter_once() {
    let (m, s) = dn100_weld_neck();
    let hub = hub_cone(&m, s);
    let weld = attributed_adjacency_graph(&m, s)
        .nodes
        .iter()
        .find(|n| {
            matches!(n.geometry, FaceGeometry::Cylinder { radius, .. } if (radius - 114.3 / 2.0).abs() < 1e-9)
        })
        .map(|n| n.face)
        .expect("the weld end's cylinder");
    assert_eq!(
        diameters_on(&m, s, hub),
        vec![131.0],
        "the kernel's own hub"
    );
    assert_eq!(
        diameters_on(&m, s, weld),
        vec![114.3],
        "the weld end states its own Ø"
    );

    let (mut imported, s2) = dn100_weld_neck();
    as_imported_from_step(&mut imported, s2);
    let hub2 = hub_cone(&imported, s2);
    assert_eq!(
        diameters_on(&imported, s2, hub2),
        vec![131.0],
        "the same hub as a STEP file states it"
    );
}

// ---------------------------------------------------------------------------
// The station graph of a turned profile: rims, cone ends, the angle.
// ---------------------------------------------------------------------------

use geometry_engine::drawing::dimensioning::{standard_drawing_auto, Dimension2d};
use geometry_engine::drawing::sheet_certificate::{certify_drawing, SheetReadbackCertificate};
use geometry_engine::drawing::station_graph::{
    station_completeness, AxisCompleteness, StationCompleteness,
};
use geometry_engine::drawing::types::Drawing;

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

/// The face on the plane square to `axis` at `offset`.
fn plane_face(m: &BRepModel, s: SolidId, axis: usize, offset: f64) -> u32 {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .find(|n| match &n.geometry {
            FaceGeometry::Plane { origin, normal } => {
                normal[axis].abs() > 1.0 - 1e-9 && (origin[axis] - offset).abs() < 1e-9
            }
            _ => false,
        })
        .map(|n| n.face)
        .unwrap_or_else(|| panic!("no plane square to axis {axis} at {offset}"))
}

/// The cylinder face of radius `r`.
fn cylinder_face(m: &BRepModel, s: SolidId, r: f64) -> u32 {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .find(|n| matches!(n.geometry, FaceGeometry::Cylinder { radius, .. } if (radius - r).abs() < 1e-9))
        .map(|n| n.face)
        .unwrap_or_else(|| panic!("no cylinder of radius {r}"))
}

/// A dimension made from a template of the sheet's own kind, with no drawn
/// ends (so nothing but its faces and value resolves it).
fn dim(
    t: &Dimension2d,
    id: &str,
    kind: &str,
    value: f64,
    entities: Vec<u32>,
    dir: [f64; 3],
) -> Dimension2d {
    let mut d = t.clone();
    d.id = id.to_string();
    d.kind = kind.to_string();
    d.value = value;
    d.label = format!("{value}");
    d.entities = entities;
    d.dir3 = Some(dir);
    d.axis3 = None;
    d.pid = None;
    d.datum = None;
    d.members = Vec::new();
    d.member_points = Vec::new();
    d.chain_from = None;
    d.a = [0.0, 0.0];
    d.b = [0.0, 0.0];
    d
}

/// The automatic sheet of `s` with every dimension replaced by `dims`, all
/// in its first view, and no hole table.
fn sheet_stating(
    m: &BRepModel,
    s: SolidId,
    dims: impl FnOnce(&Dimension2d) -> Vec<Dimension2d>,
) -> Drawing {
    let mut sheet = standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("auto sheet");
    let template = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .next()
        .expect("the automatic sheet has a dimension to copy")
        .clone();
    for v in &mut sheet.views {
        v.dimensions.clear();
    }
    sheet.views[0].dimensions = dims(&template);
    sheet.hole_sites.clear();
    sheet
}

fn axis<'a>(v: &'a StationCompleteness, name: &str) -> &'a AxisCompleteness {
    v.per_axis.iter().find(|a| a.axis == name).expect("axis")
}

/// The flange without its bolt holes, stated the way a turner reads it: the
/// extents, the raised face's 2 and the plate's 22 from the raised face, and
/// the hub's angle -- with `extra` besides (the hub's Ø131, the 48 to the end
/// of its taper, both, or neither).
fn hub_stated(extra: &[&str]) -> StationCompleteness {
    let (m, s) = dn100(false, 48.0);
    let hub = hub_cone(&m, s);
    let weld = cylinder_face(&m, s, 114.3 / 2.0);
    let (z0, z2, z22) = (
        plane_face(&m, s, 2, 0.0),
        plane_face(&m, s, 2, 2.0),
        plane_face(&m, s, 2, 22.0),
    );
    let sheet = sheet_stating(&m, s, |t| {
        let mut v = vec![
            dim(t, "ex", "extent", 220.0, vec![], X),
            dim(t, "ey", "extent", 220.0, vec![], Y),
            dim(t, "ez", "extent", 54.0, vec![], Z),
            dim(t, "rf", "length", 2.0, vec![z2, z0], Z),
            dim(t, "plate", "length", 22.0, vec![z22, z0], Z),
            dim(t, "taper", "angle", 17.8, vec![hub], Z),
        ];
        if extra.contains(&"131") {
            v.push(dim(t, "d131", "diameter", 131.0, vec![hub], X));
        }
        if extra.contains(&"48") {
            v.push(dim(t, "z48", "length", 48.0, vec![hub, weld, z0], Z));
        }
        v
    });
    station_completeness(&m, s, &sheet).expect("the part has a box")
}

/// A turned cone is located by its two diameters and its length, or by any
/// two of them and its angle (ISO 3040). The weld neck's hub stated by its
/// angle and the weld end's Ø114.3 alone leaves the end of its taper (z = 48,
/// the circle where the taper meets the weld end) and its Ø131 (where it
/// leaves the plate, x = 110 -/+ 65.5) located by nothing; adding either one
/// locates both through the angle; adding both states the angle twice.
///
/// RED before the stations were widened: a circle where two turned faces
/// meet was no station and a cone's end no size, so the graph read "Z 4 of 4
/// located" with neither the 48 nor the Ø131 on the sheet.
///
/// Mutations: no rim stations -> the 48 is not missing -> RED; cone ends
/// tied to the axis unconditionally -> the Ø131 is not missing -> RED; no
/// angle closure -> Ø131 alone leaves the 48 missing -> RED.
#[test]
fn a_hub_taper_is_located_by_two_of_its_length_and_diameters_and_its_angle() {
    let (m, s) = dn100(false, 48.0);
    let (hub, weld) = (hub_cone(&m, s), cylinder_face(&m, s, 114.3 / 2.0));

    let bare = hub_stated(&[]);
    let z = axis(&bare, "Z");
    assert_eq!(z.missing.len(), 1, "{:?}", bare.summary);
    assert!(
        (z.missing[0].offsets[0] - 48.0).abs() < 1e-6,
        "{:?}",
        z.missing
    );
    assert_eq!(z.missing[0].faces, {
        let mut f = vec![hub, weld];
        f.sort();
        f
    });
    for name in ["X", "Y"] {
        let mut at: Vec<f64> = axis(&bare, name)
            .missing
            .iter()
            .flat_map(|g| g.offsets.iter().copied())
            .collect();
        at.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        assert_eq!(at.len(), 2, "{name}: {:?}", bare.summary);
        assert!(
            (at[0] - (110.0 - 65.5)).abs() < 1e-6 && (at[1] - (110.0 + 65.5)).abs() < 1e-6,
            "{name}: {at:?}"
        );
    }

    for extra in [&["131"][..], &["48"][..]] {
        let v = hub_stated(extra);
        assert!(v.all_located(), "{extra:?}: {:?}", v.summary);
        for a in &v.per_axis {
            assert!(
                a.redundant.is_empty(),
                "{extra:?} {}: {:?}",
                a.axis,
                a.redundant
            );
        }
    }

    let both = hub_stated(&["131", "48"]);
    assert!(both.all_located(), "{:?}", both.summary);
    let z = axis(&both, "Z");
    assert!(
        z.redundant
            .iter()
            .any(|c| c.dimensions.first().map(String::as_str) == Some("taper")),
        "the angle is stated twice: {:?}",
        z.redundant
    );
}

/// A length owed to the end of a taper is re-measured on the LIVE model,
/// between the circle where the taper meets the weld end and the raised face:
/// the sheet that states it 48, certified against the same flange with its
/// taper ending at z = 46, reads 46 and stale -- and the sheet unsound.
///
/// Mutation: re-measure a rim as its first face's own station -> "no longer
/// stands at a station" (moved), not 46 -> RED.
#[test]
fn a_length_owed_to_the_end_of_a_taper_is_remeasured_on_the_live_model() {
    let (m, s) = dn100(false, 48.0);
    let (hub, weld, z0) = (
        hub_cone(&m, s),
        cylinder_face(&m, s, 114.3 / 2.0),
        plane_face(&m, s, 2, 0.0),
    );
    let mut sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("auto sheet");
    let template = sheet.views[0]
        .dimensions
        .first()
        .expect("a dimension to copy")
        .clone();
    let mut owed = dim(&template, "z48", "length", 48.0, vec![hub, weld, z0], Z);
    owed.datum = Some(geometry_engine::readable::DatumDescriptor {
        kind: "station".to_string(),
        name: format!("face {z0}"),
        origin: [0.0, 0.0, 0.0],
    });
    sheet.views[0].dimensions.push(owed);

    let fact = |cert: &SheetReadbackCertificate| {
        cert.facts
            .iter()
            .find(|f| {
                f.datum.as_ref().is_some_and(|d| d.kind == "station") && f.face_ids.contains(&hub)
            })
            .map(|f| (f.live.measured, format!("{:?}", f.live.verdict)))
            .expect("the owed length is a fact of the certificate")
    };
    let same = certify_drawing(&m, &sheet);
    let (measured, verdict) = fact(&same);
    assert!(
        (measured.unwrap_or(0.0) - 48.0).abs() < 1e-6,
        "{measured:?}"
    );
    assert_eq!(verdict, "Consistent");

    let (moved, s2) = dn100(false, 46.0);
    assert_eq!(s2, s, "fixture: the same solid id");
    assert_eq!(
        (
            hub_cone(&moved, s2),
            cylinder_face(&moved, s2, 114.3 / 2.0),
            plane_face(&moved, s2, 2, 0.0)
        ),
        (hub, weld, z0),
        "fixture: the same faces"
    );
    let cert = certify_drawing(&moved, &sheet);
    let (measured, verdict) = fact(&cert);
    assert!(
        (measured.unwrap_or(0.0) - 46.0).abs() < 1e-6,
        "{measured:?} {verdict}"
    );
    assert_eq!(verdict, "Stale");
    assert!(!cert.sound, "a stale owed length makes the sheet unsound");
}

/// The automatic sheet of the weld neck as a STEP file gives it states the
/// hub's Ø131, and the station graph finds every station of the profile
/// located -- the end of the taper through its angle and its two diameters.
/// RED before: the sheet carried neither the Ø131 nor the 48 and the graph
/// said complete.
#[test]
fn the_automatic_sheet_of_a_step_weld_neck_locates_its_whole_profile() {
    let (mut m, s) = dn100_weld_neck();
    as_imported_from_step(&mut m, s);
    let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("auto sheet");
    let diameters: Vec<f64> = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|d| d.kind == "diameter")
        .map(|d| (d.value * 1000.0).round() / 1000.0)
        .collect();
    assert!(diameters.contains(&131.0), "the hub's Ø131: {diameters:?}");
    let cert = certify_drawing(&m, &sheet);
    let stations = cert.station_completeness.clone().expect("station graph");
    assert!(stations.all_located(), "{:?}", stations.summary);
}

/// A section through a turned part's axis draws the cut and what is SEEN
/// beyond it, never what the part hides. The weld neck cut through its axis:
/// through the open bore one sees only the bore's far wall, so no line may
/// cross the bore between its two ends -- while the cut's own outline, the
/// bore's two walls, is drawn. RED before: the far halves of the raised
/// face's, the plate's and the taper's circles (z = 2, 22, 48) were inked
/// straight across the bore (found 2026-12-02 on the DN100 sheet).
///
/// Mutation: treat every edge behind the plane as seen -> lines across the
/// bore -> RED.
#[test]
fn a_section_through_a_weld_neck_draws_nothing_across_its_open_bore() {
    let (m, s) = dn100(false, 48.0);
    let view = geometry_engine::drawing::section_view(
        &m,
        s,
        uuid::Uuid::nil(),
        Point3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        "SECTION A-A",
        [0.0, 0.0],
        1.0,
    )
    .expect("hidden lines decided")
    .expect("the plane cuts the flange");
    let r_bore = 107.1 / 2.0;
    // Strictly inside the open bore, half a millimetre clear of its walls and
    // of its two ends (the bore's end circles, seen through it, lie there).
    let inside = |p: [f64; 2]| p[0].abs() < r_bore - 0.5 && p[1] > 0.5 && p[1] < 53.5;
    let across: Vec<([f64; 2], [f64; 2])> = view
        .polylines
        .iter()
        .flat_map(|pl| pl.points.windows(2).map(|w| (w[0], w[1])))
        .filter(|(a, b)| {
            inside(*a) || inside(*b) || inside([0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])])
        })
        .collect();
    assert!(across.is_empty(), "lines across the open bore: {across:?}");
    let wall = |x: f64| {
        view.polylines.iter().any(|pl| {
            pl.points.windows(2).any(|w| {
                (w[0][0] - x).abs() < 1e-6
                    && (w[1][0] - x).abs() < 1e-6
                    && (w[0][1] - w[1][1]).abs() > 1.0
            })
        })
    };
    assert!(
        wall(r_bore) && wall(-r_bore),
        "the bore's two walls are drawn"
    );
}

/// The automatic sheet of the weld neck states each fact once. Its table
/// held a closed chain -- the raised face's 2, the plate's 20 and the weld
/// end's 32 under the overall 54 -- all four inked as requirements, the
/// certificate naming the cycle. And its bolt holes, stated by their
/// bolt-circle callout, were also "located" by hole-table rows the sheet
/// does not print and, since step 3, by owed X and Y lengths. Now the chain
/// keeps every link and prints the overall as a reference, "(54)"; the
/// bolt circle locates its holes; and the graph finds no cycle on any axis
/// -- every station still located. RED before: X and Y each named eight
/// cycles of an unprinted row with an owed length.
///
/// Mutations: mark no reference -> Z names the chain -> RED; the bolt
/// circle locates nothing -> the sheet owes X and Y lengths to the bolt
/// holes -> RED.
#[test]
fn the_automatic_sheet_of_a_weld_neck_states_no_length_twice() {
    let (mut m, s) = dn100_weld_neck();
    as_imported_from_step(&mut m, s);
    let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("auto sheet");
    let stations = certify_drawing(&m, &sheet)
        .station_completeness
        .expect("station graph");
    assert!(stations.all_located(), "{:?}", stations.summary);
    for a in &stations.per_axis {
        assert!(a.redundant.is_empty(), "{}: {:?}", a.axis, a.redundant);
    }
    let along_z: Vec<f64> = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|d| matches!(d.kind.as_str(), "length" | "extent" | "position"))
        .filter(|d| d.dir3.is_some_and(|v| v[2].abs() > 0.5))
        .map(|d| (d.value * 1000.0).round() / 1000.0)
        .collect();
    assert!(
        along_z.contains(&54.0),
        "the overall length is kept: {along_z:?}"
    );
    let labels: Vec<&str> = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .map(|d| d.label.as_str())
        .collect();
    assert!(
        labels.contains(&"(54)"),
        "the overall length is a reference: {labels:?}"
    );
    let owed: Vec<(String, f64)> = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|d| d.datum.as_ref().is_some_and(|x| x.kind == "station"))
        .map(|d| (d.label.clone(), d.value))
        .collect();
    assert!(
        owed.is_empty(),
        "the bolt circle and the hub's cone leave nothing owed: {owed:?}"
    );
}

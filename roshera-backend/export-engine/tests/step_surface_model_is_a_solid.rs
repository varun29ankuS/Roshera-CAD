// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A part saved as surfaces (`SHELL_BASED_SURFACE_MODEL`) whose skin is
//! closed is the solid it encloses. Two of fifty benchmark parts are saved
//! so; both imported as nothing, without an error.

use export_engine::formats::step::diagnostics::{ImportReport, Severity};
use export_engine::formats::step::import_step_text_with_report;
use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};

const MODEL: &str = "SHELL_BASED_SURFACE_MODEL";

/// A 10 x 20 x 30 block as our writer saves it: a solid.
fn block() -> String {
    let mut m = BRepModel::new();
    TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 20.0, 30.0)
        .expect("block");
    let f = tempfile::NamedTempFile::new().expect("temp file");
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(export_engine::formats::step::export_brep_to_step(
            &m,
            f.path(),
        ))
        .expect("export");
    std::fs::read_to_string(f.path()).expect("read back")
}

/// The same block saved as surfaces: its shell the item of a surface model.
fn as_surfaces(step: &str) -> String {
    let at = step.find("MANIFOLD_SOLID_BREP(").expect("a solid");
    let end = at + step[at..].find(");").expect("record end");
    let record = &step[at..end];
    let shell = &record[record.rfind('#').expect("shell")..];
    step.replace(&format!("{record})"), &format!("{MODEL}('',({shell}))"))
        .replace(
            "ADVANCED_BREP_SHAPE_REPRESENTATION",
            "MANIFOLD_SURFACE_SHAPE_REPRESENTATION",
        )
}

fn read(step: &str) -> (BRepModel, ImportReport) {
    import_step_text_with_report(step, "surfaces.step").expect("import")
}

fn volume(m: &mut BRepModel) -> f64 {
    let id = m.solids.iter().map(|(id, _)| id).next().expect("a solid");
    m.calculate_solid_volume(id).expect("volume")
}

/// Mutation: do not register the surface-model handler -> no solid -> RED.
#[test]
fn a_closed_skin_is_read_as_its_solid() {
    let (mut m, report) = read(&as_surfaces(&block()));
    assert_eq!(m.solids.len(), 1, "{:?}", report.warnings);
    assert!(report.ok);
    assert!(
        report.validation.iter().all(|v| v.sound),
        "{:?}",
        report.validation
    );
    assert!((volume(&mut m) - 6000.0).abs() < 1e-6);
}

/// The unit is the surface model's own, as for a solid.
///
/// Mutation: leave the surface model out of `solid_contexts` and add a second,
/// unused context in inches -> read in the wrong unit -> RED.
#[test]
fn a_skins_own_context_sets_the_unit() {
    let step = as_surfaces(&block()).replace(".MILLI.,.METRE.", ".CENTI.,.METRE.");
    let orphan = "#900001=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n\
        #900002=(NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.));\n\
        #900003=(NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT());\n\
        #900004=(GEOMETRIC_REPRESENTATION_CONTEXT(3) \
        GLOBAL_UNIT_ASSIGNED_CONTEXT((#900001,#900002,#900003)) \
        REPRESENTATION_CONTEXT('',''));\n";
    let at = step.rfind("ENDSEC;").expect("end of data");
    let step = format!("{}{orphan}{}", &step[..at], &step[at..]);
    let (mut m, _) = read(&step);
    let v = volume(&mut m);
    assert!((v - 6.0e6).abs() < 1e-3, "10 x 20 x 30 cm, read as {v} mm3");
}

/// A shell the file also states as a solid is that solid, not a second one.
///
/// Mutation: always add a new solid -> two -> RED.
#[test]
fn a_shell_a_solid_owns_is_not_copied() {
    let solid = block();
    let at = solid.find("MANIFOLD_SOLID_BREP(").expect("a solid");
    let record = &solid[at..at + solid[at..].find(");").expect("end")];
    let shell = &record[record.rfind('#').expect("shell")..];
    let end = solid.rfind("ENDSEC;").expect("end of data");
    let both = format!(
        "{}#900001={MODEL}('',({shell}));\n{}",
        &solid[..end],
        &solid[end..]
    );
    let (m, _) = read(&both);
    assert_eq!(m.solids.len(), 1);
}

/// An open surface beside the skin bounds nothing: the report names it.
///
/// Mutation: drop the open-surface warning -> RED.
#[test]
fn an_open_surface_beside_the_skin_is_reported() {
    let step = as_surfaces(&block());
    let at = step.find(&format!("{MODEL}('',(")).expect("model") + MODEL.len() + 5;
    let face_at = step.find("=ADVANCED_FACE").expect("a face");
    let face = &step[step[..face_at].rfind('#').expect("id")..face_at];
    let mut step = format!("{}#900001,{}", &step[..at], &step[at..]);
    let end = step.rfind("ENDSEC;").expect("end of data");
    step.insert_str(end, &format!("#900001=OPEN_SHELL('',({face}));\n"));
    let (m, report) = read(&step);
    assert_eq!(m.solids.len(), 1, "{:?}", report.warnings);
    assert!(
        report.warnings.iter().any(|w| w.entity == MODEL
            && matches!(w.severity, Severity::Warn)
            && w.message.contains("#900001 (1 faces)")),
        "{:?}",
        report.warnings
    );
}

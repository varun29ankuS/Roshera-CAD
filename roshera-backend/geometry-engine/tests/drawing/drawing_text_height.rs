// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A sheet's lettering has the height its size asks for (ISO 3098): 2.5 mm
//! capitals on A4 and A3, 3.5 mm on A2 and larger, in every format it is exported to.
//!
//! Every size on a sheet was a constant (2.5 mm capitals, 1.7 mm for the title
//! block's field names), and the DXF kept literal copies: a hole tag, a table
//! cell or a feature control frame was written 2.6 mm high where the SVG set
//! 2.5, and the title block's em sizes were written as capital heights, 43 %
//! too tall.
//!
//! Mutations (each run, each RED): make `SheetClass::of` answer `Small` for
//! every sheet -> `every_text_has_...`; put a literal 2.6 back as a DXF hole
//! tag's size, or pass a size to `text_entity` as the capital height ->
//! `the_dxf_letters_...`; set `field_label` to 2.4 -> `every_text_has_...`.

use geometry_engine::drawing::dimensioning::standard_drawing_on_sheet;
use geometry_engine::drawing::layout::CAP_HEIGHT_OF_EM;
use geometry_engine::drawing::types::{
    Drawing, PlacedDatumSymbol, PlacedFcfBlock, ProjectionAngle, SheetSize,
};
use geometry_engine::drawing::{render_drawing_dxf, render_drawing_svg, verify_drawing, Lettering};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

/// An 80 x 60 x 20 plate with four bores of three sizes (so a hole table, its
/// tags, its origin mark and SECTION A-A), a datum symbol and a frame.
fn sheet(size: SheetSize, scale: f64) -> Drawing {
    let mut m = BRepModel::new();
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(80.0, 60.0, 20.0)
            .unwrap(),
    );
    for (x, y, r) in [
        (-28.0, -18.0, 3.0),
        (28.0, -18.0, 3.0),
        (-28.0, 18.0, 4.0),
        (10.0, 10.0, 9.0),
    ] {
        let bore = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, y, -11.0), Vector3::Z, r, 22.0)
                .unwrap(),
        );
        let cut = BooleanOptions::default();
        s = boolean_operation(&mut m, s, bore, BooleanOp::Difference, cut).unwrap();
    }
    let mut d = standard_drawing_on_sheet(
        &m,
        s,
        uuid::Uuid::nil(),
        ProjectionAngle::Third,
        size.landscape(),
        scale,
    )
    .unwrap();
    d.datum_symbols.push(PlacedDatumSymbol {
        label: "A".into(),
        anchor: [60.0, 40.0],
        owner_view: 0,
        feature_pid: None,
    });
    d.fcf_blocks.push(PlacedFcfBlock {
        characteristic_glyph: "\u{23E5}".into(),
        tolerance_text: "0.05".into(),
        datum_labels: vec!["A".into()],
        anchor: [100.0, 40.0],
        leader_to: None,
        owner_view: 0,
        feature_pid: None,
        annotation_index: None,
        annotation_id: None,
    });
    d.title_block.supplementary_title = "LEFT HAND".into();
    d
}

/// One text the SVG inks.
#[derive(Debug)]
struct Inked {
    class: String,
    em: f64,
    y: f64,
    turned: bool,
    text: String,
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    tag[at..].split('"').next()
}

/// The font size, in px (== mm), the SVG's stylesheet gives a text of these
/// classes: the last of them whose rule states one.
fn css_font_px(svg: &str, classes: &str) -> f64 {
    let (rule, px) = classes
        .split(' ')
        .rev()
        .filter_map(|class| {
            let at = svg.find(&format!(".{class} {{"))?;
            let rule = &svg[at..at + svg[at..].find('}').unwrap()];
            Some((rule, rule.find("px")?))
        })
        .next()
        .unwrap_or_else(|| panic!("no font size for .{classes}"));
    let start = rule[..px]
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map_or(0, |i| i + 1);
    rule[start..px].parse().unwrap()
}

/// Every text of the sheet but the owner's mark and the review watermark,
/// which are not lettering.
fn inked(svg: &str) -> Vec<Inked> {
    svg.split("<text ")
        .skip(1)
        .filter_map(|t| {
            let (tag, rest) = t.split_once('>').unwrap();
            let tag = format!(" {tag}");
            let class = attr(&tag, "class").unwrap().to_string();
            if class.starts_with("logo") || class == "watermark" {
                return None;
            }
            let em = match attr(&tag, "style").and_then(|s| s.strip_prefix("font-size:")) {
                Some(s) => s.trim_end_matches("px").parse().unwrap(),
                None => css_font_px(svg, &class),
            };
            // The text without its symbol spans.
            let mut text = String::new();
            let mut in_tag = false;
            for c in rest[..rest.find("</text>").unwrap()].chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    c if !in_tag => text.push(c),
                    _ => {}
                }
            }
            Some(Inked {
                class,
                em,
                y: attr(&tag, "y").unwrap().parse().unwrap(),
                turned: tag.contains("rotate("),
                text,
            })
        })
        .collect()
}

/// `(value, height, y, turned)` of every TEXT entity.
fn dxf_texts(dxf: &str) -> Vec<(String, f64, f64, bool)> {
    let lines: Vec<&str> = dxf.lines().map(str::trim).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        if (lines[i], lines[i + 1]) != ("0", "TEXT") {
            i += 1;
            continue;
        }
        let (mut value, mut h, mut y, mut turned) = (String::new(), 0.0, 0.0, false);
        let mut j = i + 2;
        while j + 1 < lines.len() && lines[j] != "0" {
            let v = lines[j + 1];
            match lines[j] {
                "1" => value = v.to_string(),
                "40" => h = v.parse().unwrap(),
                "20" => y = v.parse().unwrap(),
                "50" => turned = v.parse::<f64>().unwrap().abs() > 1e-6,
                _ => {}
            }
            j += 2;
        }
        out.push((value, h, y, turned));
        i = j;
    }
    out
}

const SIZES: [(SheetSize, f64, f64); 3] = [
    (SheetSize::A4, 0.5, 2.5),
    (SheetSize::A3, 1.0, 2.5),
    (SheetSize::A2, 2.0, 3.5),
];

#[test]
fn every_text_has_the_capitals_its_sheet_size_asks_for() {
    for (size, scale, need) in SIZES {
        let svg = render_drawing_svg(&sheet(size, scale));
        let texts = inked(&svg);
        for class in [
            "label",
            "dim-text",
            "hole-tag",
            "hole-table-text",
            "datum-marker-label",
            "cutting-plane-label",
            "gdt-datum-label",
            "gdt-fcf-text",
            "notes-strip",
            "field-label",
            "field-value",
            "title-value",
            "title-sub",
            "drwg-number",
        ] {
            assert!(
                texts.iter().any(|t| t.class.starts_with(class)),
                "{size:?}: the fixture inks a .{class}"
            );
        }
        for t in &texts {
            // A field's name is small print (ISO 7200): 2.5 mm on any sheet.
            let need = if t.class == "field-label" { 2.5 } else { need };
            let cap = t.em * CAP_HEIGHT_OF_EM;
            assert!(
                cap >= need - 1e-9,
                "{size:?}: .{} '{}' has {cap:.2} mm capitals, asked {need}",
                t.class,
                t.text
            );
        }
    }
}

#[test]
fn the_dxf_letters_are_the_svg_letters() {
    for (size, scale, _) in SIZES {
        let d = sheet(size, scale);
        let h = d.sheet().height();
        let dxf = String::from_utf8(render_drawing_dxf(&d).unwrap()).unwrap();
        let entities = dxf_texts(&dxf);
        for t in inked(&render_drawing_svg(&d)) {
            // The DXF carries neither the zone marks nor the section's
            // cutting plane (its line and its letters).
            if matches!(t.class.as_str(), "zone" | "cutting-plane-label") {
                continue;
            }
            let cap = t.em * CAP_HEIGHT_OF_EM;
            // SVG centres these on `y`; a DXF text stands on its baseline.
            let centred = matches!(t.class.as_str(), "gdt-datum-label" | "gdt-fcf-text");
            let base = h - t.y - if centred { 0.5 * cap } else { 0.0 };
            let text = t.text.replace('\u{2014}', "-");
            let same: Vec<_> = entities
                .iter()
                .filter(|e| e.0 == text || !e.0.is_ascii())
                .collect();
            assert!(
                same.iter().any(|e| (e.1 - cap).abs() < 0.01
                    && e.3 == t.turned
                    && (t.turned || (e.2 - base).abs() < 0.01)),
                "{size:?}: .{} '{}' ({cap:.2} mm capitals, baseline {base:.2}) in the DXF: {same:?}",
                t.class,
                t.text
            );
        }
    }
}

/// The step is at A2 (founder's rule, 2026-11-26), whichever way up the paper
/// lies and whether its size is named or given in millimetres.
#[test]
fn the_step_to_large_lettering_is_at_a2() {
    let custom = |width, height| Lettering::for_sheet(&SheetSize::Custom { width, height });
    for size in [SheetSize::A4, SheetSize::A3] {
        assert_eq!(
            Lettering::for_sheet(&size),
            Lettering::for_capitals(2.5),
            "{size:?}"
        );
    }
    for size in [SheetSize::A2, SheetSize::A1, SheetSize::A0] {
        assert_eq!(
            Lettering::for_sheet(&size),
            Lettering::for_capitals(3.5),
            "{size:?}"
        );
    }
    assert_eq!(custom(594.0, 420.0), Lettering::for_capitals(3.5));
    assert_eq!(custom(420.0, 594.0), Lettering::for_capitals(3.5));
    assert_eq!(custom(900.0, 297.0), Lettering::for_capitals(2.5));
}

#[test]
fn the_larger_letters_do_not_collide() {
    for (size, scale, _) in SIZES {
        let mut d = sheet(size, scale);
        // The hand-placed symbols are there for their lettering only.
        d.datum_symbols.clear();
        d.fcf_blocks.clear();
        let report = verify_drawing(&d);
        let collisions: Vec<_> = report
            .issues
            .iter()
            .filter(|i| format!("{:?}", i.kind).contains("Collision"))
            .collect();
        assert!(collisions.is_empty(), "{size:?}: {collisions:?}");
    }
}

/// Every letter of a dimension and its tolerance stays between its own line
/// and the next lane's, in both letterings: two stacked limits of size, the
/// tallest text a lane holds, and two stacked deviations. Everything follows
/// from the required capital height, so a height no sheet asks for yet (3 mm,
/// ASME Y14.2's ordinary text) holds too.
///
/// Mutation: keep the small lettering's 8 mm pitch in the large one -> the
/// upper limit's capitals reach the next line -> RED.
#[test]
fn a_lane_holds_a_stacked_tolerance() {
    for l in [2.5, 3.0, 3.5, 5.0].map(Lettering::for_capitals) {
        let cap = CAP_HEIGHT_OF_EM * l.text;
        // The letters meet the height asked for and are no taller than the
        // font's 0.1 mm step makes them.
        assert!(cap >= l.cap_required - 1e-9 && cap < l.cap_required + 0.07 + 1e-9);
        // A number's baseline stands 1.4 mm off its line.
        for rise in [l.limits_pitch, l.upper_rise] {
            assert!(
                1.4 + rise + cap < l.lane_pitch - 0.3,
                "{l:?}: a stack {rise} high reaches the next lane"
            );
        }
        // The two lines of a stack are apart.
        assert!(l.limits_pitch - cap >= 1.0, "{l:?}");
        assert!(l.upper_rise + l.lower_drop - cap >= 1.0, "{l:?}");
        // Two lines of notes, and a table's rows, are apart by the ISO 3098-1
        // baseline spacing of type B lettering, 1.9 times the capitals.
        for pitch in [l.notes_pitch, l.table_row] {
            assert!(pitch >= 1.9 * l.cap_required - 1e-9, "{l:?}");
        }
        // A frame's text and a datum's letter stand clear of their border.
        assert!(l.gdt_frame >= l.text + 2.0 - 1e-9);
        assert!(l.gdt_box_half >= 0.5 * l.text + 1.0 - 1e-9);
    }
}

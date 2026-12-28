//! The fonts a sheet's PDF and picture are set in.
//!
//! `usvg` has no built-in fonts: without the system's, every `<text>` renders
//! as nothing. They are loaded once per process (a few hundred milliseconds).

use std::sync::{Arc, LazyLock};

use svg2pdf::usvg::fontdb::{Database, Family, Query, ID};
use svg2pdf::usvg::{FontResolver, Options};

use super::svg::{DRAFTING_SYMBOLS, SYMBOL_FONTS};

static FONTS: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut db = Database::new();
    db.load_system_fonts();
    Arc::new(db)
});

/// The font a `sym` span is set in, where this machine has one of its stack.
fn symbol_font(db: &Database) -> Option<ID> {
    db.query(&Query {
        families: &SYMBOL_FONTS.map(Family::Name),
        ..Query::default()
    })
}

/// How a sheet's SVG is read for the PDF and the picture.
///
/// `usvg` sets a WHOLE label once per font used in it, and where a glyph is
/// missing takes the first font that has every glyph for all of it: "Ø2.5 ↧
/// 9.5 FAR SIDE" came out in a serif because the sheet's sans-serif has no ↧,
/// although the ↧ has a span and a font of its own. So a drafting symbol the
/// text font lacks is left to that span.
pub(super) fn text_options() -> Options<'static> {
    let any = FontResolver::default_fallback_selector();
    Options {
        fontdb: Arc::clone(&FONTS),
        font_resolver: FontResolver {
            select_fallback: Box::new(move |c, used, db| {
                let own = symbol_font(db).filter(|_| DRAFTING_SYMBOLS.contains(&c));
                match (own, used.first()) {
                    (Some(own), Some(&text)) if own != text => None,
                    _ => any(c, used, db),
                }
            }),
            ..FontResolver::default()
        },
        ..Options::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svg2pdf::usvg::{Group, Node, Tree};

    /// (character, font) of every glyph set, in order.
    fn set(label: &str) -> Vec<(String, ID)> {
        fn walk(g: &Group, out: &mut Vec<(String, ID)>) {
            for n in g.children() {
                match n {
                    Node::Group(g) => walk(g, out),
                    Node::Text(t) => {
                        let glyphs = t.layouted().iter().flat_map(|s| &s.positioned_glyphs);
                        out.extend(glyphs.map(|p| (p.text.clone(), p.font)));
                    }
                    _ => {}
                }
            }
        }
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"50\"><style>\
             .t {{ font: 500 5px sans-serif; }} {}</style>\
             <text class=\"t\" x=\"5\" y=\"20\">{}</text></svg>",
            super::super::svg::symbol_style(),
            super::super::svg::ink_text(label)
        );
        let tree = Tree::from_str(&svg, &text_options()).expect("svg");
        let mut out = Vec::new();
        walk(tree.root(), &mut out);
        out
    }

    /// The words of a callout are set in the sheet's letters whether or not a
    /// depth, counterbore or countersink mark stands among them, and the mark
    /// is there.
    ///
    /// Mutation: read the sheet with `usvg`'s own fallback -> RED.
    #[test]
    fn a_symbol_does_not_change_the_letters_beside_it() {
        let plain = set("4\u{00D7} \u{00D8}2.5 9.5 FAR SIDE");
        let letters = plain.first().expect("glyphs").1;
        assert!(plain.iter().all(|g| g.1 == letters), "fixture: one font");
        let Some(own) = symbol_font(&FONTS) else {
            // No symbol font here: the label may change face, never lose a mark.
            let marked = set("\u{00D8}2.5 \u{21A7} 9.5");
            assert!(marked.iter().any(|g| g.0 == "\u{21A7}"), "{marked:?}");
            return;
        };
        for mark in DRAFTING_SYMBOLS {
            let glyphs = set(&format!("4\u{00D7} \u{00D8}2.5 {mark} 9.5 FAR SIDE"));
            let (marks, words): (Vec<_>, Vec<_>) =
                glyphs.into_iter().partition(|g| g.0 == mark.to_string());
            assert_eq!(marks.len(), 1, "{mark}: drawn once");
            assert_ne!(marks[0].1, letters, "{mark}: in a font that has it");
            assert!(words.iter().all(|g| g.1 == letters), "{mark}: {words:?}");
        }
        assert_ne!(own, letters, "the symbol font is not the sheet's own");
    }
}

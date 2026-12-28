//! Notes written on a sheet by an agent or a person: the numbered lines of
//! the notes strip, under the ones the sheet states itself (projection,
//! units, general tolerance).
//!
//! A note is words. The kernel cannot measure them, so the certificate lists
//! each as text nobody checked. What the sheet already states from its own
//! record is not to be said twice in words that can disagree: a note giving
//! the units or a general tolerance is refused, with where to state it.

use serde::{Deserialize, Serialize};

use super::added_dimension::{refuse, DimensionPlan, DimensionRefusal};
use super::hands::LayoutEdit;
use super::layout::{compute_layout, placed_line_segments, segment_crosses_rect, SheetItemKind};
use super::types::Drawing;

/// Most notes on one sheet.
pub const MOST_NOTES: usize = 12;
/// Longest note, characters.
pub const LONGEST_NOTE: usize = 240;

/// One note, as written, and who wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetNote {
    pub text: String,
    pub by: String,
}

/// The notes as the strip prints them, numbered in their order.
pub(crate) fn printed(notes: &[SheetNote]) -> impl Iterator<Item = String> + '_ {
    notes
        .iter()
        .enumerate()
        .map(|(i, n)| format!("{}. {}", i + 1, n.text))
}

/// The note with single spaces, or why it cannot be one.
fn read(text: &str) -> Result<String, DimensionRefusal> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(refuse("empty_note", "a note has no words"));
    }
    if text.chars().any(char::is_control) {
        return Err(refuse(
            "unprintable_note",
            "a note holds a character that does not print",
        ));
    }
    let long = text.chars().count();
    if long > LONGEST_NOTE {
        return Err(refuse(
            "note_too_long",
            format!("a note is {long} characters; the most is {LONGEST_NOTE}"),
        ));
    }
    let said = text.to_uppercase();
    if said.contains("GENERAL TOLERANCE") || said.contains("ISO 2768") {
        return Err(refuse(
            "tolerance_in_note",
            format!(
                "'{text}' states a general tolerance: the title block states it \
                 (general_tolerance), and the notes print it from there"
            ),
        ));
    }
    if said.contains("DIMENSIONS IN ") || said.contains("DIMENSIONS ARE IN ") {
        return Err(refuse(
            "units_in_note",
            format!("'{text}' states the units: the sheet prints its document's own"),
        ));
    }
    Ok(text)
}

/// How many things on the sheet the notes strip lies on.
fn covered(drawing: &Drawing) -> usize {
    let layout = compute_layout(drawing);
    let lines: Vec<_> = layout
        .dimensions
        .iter()
        .flat_map(placed_line_segments)
        .collect();
    let (notes, rest): (Vec<_>, Vec<_>) = layout
        .items
        .iter()
        .filter(|i| i.kind != SheetItemKind::ZoneRef)
        .partition(|i| i.kind == SheetItemKind::NoteText);
    notes
        .iter()
        .map(|n| {
            rest.iter()
                .filter(|r| n.bbox.intersects(&r.bbox, 0.1))
                .count()
                + lines
                    .iter()
                    .filter(|l| segment_crosses_rect(l, &n.bbox))
                    .count()
        })
        .sum()
}

/// Make `texts` the notes of the sheet, in this order: a note added, changed,
/// moved or left out is one change of the list. One already there keeps who
/// wrote it.
pub fn plan_notes(
    before: &Drawing,
    texts: &[String],
    by: &str,
) -> Result<DimensionPlan, DimensionRefusal> {
    if texts.len() > MOST_NOTES {
        return Err(refuse(
            "too_many_notes",
            format!("{} notes; the most is {MOST_NOTES}", texts.len()),
        ));
    }
    let mut notes: Vec<SheetNote> = Vec::with_capacity(texts.len());
    for text in texts {
        let text = read(text)?;
        if notes.iter().any(|n| n.text.eq_ignore_ascii_case(&text)) {
            return Err(refuse(
                "note_twice",
                format!("'{text}' is in the list twice"),
            ));
        }
        let by = before
            .sheet_notes
            .iter()
            .find(|n| n.text == text)
            .map_or_else(|| by.to_string(), |n| n.by.clone());
        notes.push(SheetNote { text, by });
    }
    if notes == before.sheet_notes {
        return Err(refuse("no_change", "the sheet has exactly these notes"));
    }
    let done = match notes.len() {
        0 => "the sheet's own notes are the only ones left".to_string(),
        1 => "the sheet carries 1 note".to_string(),
        n => format!("the sheet carries {n} notes"),
    };
    let edit = LayoutEdit {
        sheet_notes: Some(notes),
        ..LayoutEdit::default()
    };
    let mut drawing = before.clone();
    drawing
        .apply_layout_edit(&edit)
        .map_err(|e| refuse("not_applied", e.to_string()))?;
    if covered(&drawing) > covered(before) {
        return Err(refuse(
            "no_room",
            "the notes would lie on the drawing: shorten them, move what stands above the notes \
             strip, or take larger paper (drawing_set_sheet)",
        ));
    }
    Ok(DimensionPlan {
        drawing,
        edit,
        done,
        dimensions: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::types::SheetSize;

    fn texts(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }

    fn printed_on(d: &Drawing) -> Vec<String> {
        compute_layout(d)
            .items
            .into_iter()
            .filter(|i| i.kind == SheetItemKind::NoteText)
            .filter_map(|i| i.text)
            .collect()
    }

    /// Mutation: leave the written notes out of `note_texts` -> RED.
    #[test]
    fn notes_print_numbered_in_their_order_and_keep_their_writer() {
        let blank = Drawing::new("notes", SheetSize::A3);
        let own = printed_on(&blank);
        let first = plan_notes(
            &blank,
            &texts(&["BREAK SHARP EDGES 0.2 MAX.", "  DEBURR   ALL HOLES. "]),
            "Claude",
        )
        .expect("two notes")
        .drawing;
        assert_eq!(
            printed_on(&first)[own.len()..],
            ["1. BREAK SHARP EDGES 0.2 MAX.", "2. DEBURR ALL HOLES."]
        );
        // Turned round by someone else: the order is theirs, the words are not.
        let turned = plan_notes(
            &first,
            &texts(&[
                "DEBURR ALL HOLES.",
                "BREAK SHARP EDGES 0.2 MAX.",
                "NO PAINT.",
            ]),
            "Asha",
        )
        .expect("reordered")
        .drawing;
        let by: Vec<_> = turned.sheet_notes.iter().map(|n| n.by.as_str()).collect();
        assert_eq!(by, ["Claude", "Claude", "Asha"]);
        let none = plan_notes(&turned, &[], "Asha").expect("cleared").drawing;
        assert_eq!(printed_on(&none), own);
    }

    /// Mutation: drop either check in `read` -> its note goes on -> RED.
    #[test]
    fn a_note_does_not_restate_the_units_or_the_general_tolerance() {
        let d = Drawing::new("notes", SheetSize::A3);
        for (text, reason) in [
            ("General tolerances ISO 2768-mK", "tolerance_in_note"),
            ("General tolerance \u{00B1}0.1", "tolerance_in_note"),
            ("All dimensions in inches", "units_in_note"),
            ("   ", "empty_note"),
        ] {
            let r = plan_notes(&d, &texts(&[text]), "Claude").expect_err(text);
            assert_eq!(r.reason, reason, "{text}");
        }
        let twice = plan_notes(&d, &texts(&["NO PAINT", "no paint"]), "Claude").expect_err("twice");
        assert_eq!(twice.reason, "note_twice");
        let same = plan_notes(&d, &[], "Claude").expect_err("nothing to change");
        assert_eq!(same.reason, "no_change");
    }
}

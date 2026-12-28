//! The lettering of a sheet: how tall its text is, and every distance that
//! follows from it. The layout, the SVG/PDF and DXF writers, the checks and
//! the automatic sheet search all ask [`Lettering::for_sheet`]; no other file
//! holds a letter height, a row height or a lane pitch.
//!
//! ISO 3098-1 gives lettering in steps (2.5, 3.5, 5, 7 mm capitals). A sheet
//! prints 2.5 mm capitals on A4 and A3 and 3.5 mm on A2 and larger (founder's
//! rule, 2026-11-26; the step BS 8888's table takes after ISO 3098).
//!
//! Fonts are given as an EM size (what an SVG `font-size` is); a capital is
//! [`CAP_HEIGHT_OF_EM`] of it. A DXF TEXT height is the capital height.

use super::types::{Drawing, Sheet, SheetSize};

/// Capital height of a sans-serif face as a fraction of its font size (em):
/// about 0.70 (DejaVu Sans 0.73, Arial 0.716, Liberation Sans 0.73).
pub const CAP_HEIGHT_OF_EM: f64 = 0.70;

/// Mean glyph advance as a fraction of font size (conservative / wide).
/// Digits and uppercase in common sans faces advance about 0.56-0.62 em.
/// Using 0.62 means boxes are over-estimated (collisions over-detected,
/// never under-detected).
pub const GLYPH_ADVANCE_EM: f64 = 0.62;

/// Which of the two required heights a sheet takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SheetClass {
    /// A4 and A3.
    Small,
    /// A2 and larger.
    Large,
}

/// The shorter side (mm) from which a sheet is a large one: A2's. The one
/// place the step is set.
const LARGE_FROM_SHORT_SIDE_MM: f64 = 420.0;

impl SheetClass {
    fn of(size: &SheetSize) -> Self {
        let (w, h) = size.landscape_dims();
        if w.min(h) >= LARGE_FROM_SHORT_SIDE_MM - 1e-6 {
            Self::Large
        } else {
            Self::Small
        }
    }

    /// The capital height (mm) required on a sheet of this class: the one
    /// number every other measure is worked out from.
    fn required_capitals(self) -> f64 {
        match self {
            Self::Small => 2.5,
            Self::Large => 3.5,
        }
    }

    fn lettering(self) -> Lettering {
        Lettering::for_capitals(self.required_capitals())
    }
}

/// Every measure that follows from a required capital height, paper mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lettering {
    /// Capital height the sheet's text must have, at least.
    pub cap_required: f64,
    /// Font size (em) of every text on the drawing area: dimensions, notes,
    /// view titles, section and detail letters, tables, hole tags, GD&T,
    /// zone marks, and the title block's values.
    pub text: f64,
    /// Font size of the title block's field labels ("MATERIAL"): 2.5 mm
    /// capitals on every sheet. ISO 7200 sets a field's name smaller than
    /// what is written in it; 2.5 mm is the smallest any sheet prints.
    pub field_label: f64,
    /// Font size of the title block's title, never under the text's.
    pub title: f64,
    /// Font size of the drawing number, never under the text's.
    pub drawing_number: f64,
    /// Baseline to baseline of the notes: about 1.4 times the font size, the
    /// ISO 3098 line spacing.
    pub notes_pitch: f64,
    /// Row height of the hole table and the ordinate table: the capitals,
    /// 1 mm under them and 2.3 mm or more over them. (At 7 mm in the large
    /// lettering a 300 mm rib's 18-station table no longer fits beside its
    /// full-size views on A2, and at 7.5 mm the rib went to A1, filling 9 % of
    /// it.)
    pub table_row: f64,
    /// Half the side of a datum symbol's letter box: the text and 1 mm of
    /// air each side of it.
    pub gdt_box_half: f64,
    /// Height of a feature control frame: the text and 1 mm above and below.
    pub gdt_frame: f64,
    /// Baseline to baseline of two limits of size stacked one over the other.
    pub limits_pitch: f64,
    /// Rise of a stacked upper deviation's baseline above its value's.
    pub upper_rise: f64,
    /// Drop of a stacked lower deviation's baseline below its value's: the
    /// dimension line runs just under it.
    pub lower_drop: f64,
    /// Gap between a value, its stacked tolerance and any trailing text.
    pub stack_gap: f64,
    /// Start and baseline of the hole table's origin mark "0,0": this far
    /// left of the corner it names, and this far below it.
    pub datum_label: [f64; 2],
    /// The first dimension line's distance from the outline.
    pub standoff: f64,
    /// Between successive parallel dimension lines. A lane holds two stacked
    /// limits of size clear of the next lane's line.
    pub lane_pitch: f64,
}

impl Default for Lettering {
    /// 2.5 mm capitals, the least any sheet prints.
    fn default() -> Self {
        SheetClass::Small.lettering()
    }
}

impl Lettering {
    /// The lettering of a sheet of `size`, either way up.
    pub fn for_sheet(size: &SheetSize) -> Self {
        SheetClass::of(size).lettering()
    }

    /// The lettering whose capitals are `required` mm high, or a hair over.
    ///
    /// The font is the capital height over [`CAP_HEIGHT_OF_EM`], rounded up
    /// to 0.1 mm. Every other measure was set out at the two ISO 3098 heights
    /// in use: `at(a, b)` is `a` at 2.5 mm capitals, `b` at 3.5 mm, a straight
    /// line between them, and in proportion outside them.
    pub fn for_capitals(required: f64) -> Self {
        let at = |small: f64, large: f64| {
            if required < 2.5 {
                small * required / 2.5
            } else if required > 3.5 {
                large * required / 3.5
            } else {
                small + (large - small) * (required - 2.5)
            }
        };
        let text = (required / CAP_HEIGHT_OF_EM * 10.0 - 1e-6).ceil() / 10.0;
        Self {
            cap_required: required,
            text,
            field_label: 3.6,
            title: text.max(7.0),
            drawing_number: text.max(5.4),
            notes_pitch: at(5.0, 7.0),
            table_row: at(6.5, 6.8),
            gdt_box_half: 0.5 * text + 1.0,
            gdt_frame: text + 2.0,
            limits_pitch: at(3.7, 4.7),
            upper_rise: at(2.2, 3.5),
            lower_drop: at(1.6, 1.0),
            stack_gap: at(0.6, 0.8),
            datum_label: [at(7.0, 9.6), at(4.2, 5.6)],
            standoff: at(11.0, 12.5),
            lane_pitch: at(8.0, 10.0),
        }
    }

    /// Width of `text` in the sheet's text size, by the mean glyph advance
    /// every collision box is measured with.
    pub fn width(self, text: &str) -> f64 {
        text.chars().count() as f64 * GLYPH_ADVANCE_EM * self.text
    }

    /// Dimension band kept left of and below a dimensioned view: two lanes,
    /// the last extension line's overshoot and a little air.
    pub(crate) fn dimension_margin(self) -> f64 {
        self.standoff + self.lane_pitch + 3.0
    }

    /// Paper kept under the bottom row of views, above the title block. The
    /// lanes there want [`Self::dimension_margin`]; the sheet's fill margin
    /// (or an exact scale's own check) leaves the rest.
    pub(crate) fn pad_bottom(self) -> f64 {
        self.dimension_margin() - 4.0
    }

    /// Paper a view's title takes above it: the clearance and the letters.
    pub(crate) fn title_room(self) -> f64 {
        super::layout::LABEL_GAP + self.text
    }

    /// From the outermost ink of the upper view's lanes to the view under
    /// it: that view's title, whose letters stand clear of the last line.
    pub(crate) fn band_to_title(self) -> f64 {
        self.title_room() - 2.1
    }

    /// The least gap between two rows of views: three lanes under the upper
    /// one (the last with its extension lines' overshoot) and the lower
    /// one's title.
    pub(crate) fn row_gap(self) -> f64 {
        self.standoff + 2.0 * self.lane_pitch + 1.5 + self.band_to_title()
    }

    /// The least gap between two columns of views: two lanes and air.
    pub(crate) fn column_gap(self) -> f64 {
        self.dimension_margin() + 8.0
    }

    /// The widest gap the view layout opens for dimensions: fifteen lanes.
    /// Past this a view's dimensions are placed where there is room and the
    /// rest are reported.
    pub(crate) fn widest_gap(self) -> f64 {
        15.0 * self.lane_pitch
    }

    /// Room for a run of text that takes `at_small` mm in the small
    /// lettering (a callout, a view's title).
    pub(crate) fn run(self, at_small: f64) -> f64 {
        at_small * self.text / Self::default().text
    }

    /// `LANE-PITCH`: the accepted distances of the first dimension line from
    /// the outline.
    pub(crate) fn first_lane_window(self) -> (f64, f64) {
        (self.standoff - 3.0, self.standoff + 1.0)
    }

    /// `LANE-PITCH`: the accepted distances between two lanes.
    pub(crate) fn lane_pitch_window(self) -> (f64, f64) {
        (self.lane_pitch - 1.5, self.lane_pitch + 0.5)
    }

    /// Closer than this, a lane's number (its em box set 1.4 mm off its line)
    /// reaches the next lane's line.
    pub(crate) fn lane_reach(self) -> f64 {
        self.text + super::layout::TGAP
    }
}

/// One value for each lettering a sheet can ask for: what the sheet search
/// measures before it knows which sheet it will take.
#[derive(Debug, Clone, Default)]
pub(crate) struct PerLettering<T> {
    small: T,
    large: T,
}

impl<T> PerLettering<T> {
    pub(crate) fn measure(mut of: impl FnMut(Lettering) -> T) -> Self {
        Self {
            small: of(SheetClass::Small.lettering()),
            large: of(SheetClass::Large.lettering()),
        }
    }

    /// The value measured in `sheet`'s own lettering.
    pub(crate) fn on(&self, sheet: &Sheet) -> &T {
        match SheetClass::of(&sheet.size) {
            SheetClass::Small => &self.small,
            SheetClass::Large => &self.large,
        }
    }
}

impl Drawing {
    /// The lettering of this sheet.
    pub fn lettering(&self) -> Lettering {
        Lettering::for_sheet(&self.sheet_size)
    }
}

impl Sheet {
    /// The lettering of this sheet.
    pub fn lettering(&self) -> Lettering {
        Lettering::for_sheet(&self.size)
    }
}

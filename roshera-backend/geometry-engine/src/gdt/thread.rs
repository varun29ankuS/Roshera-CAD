//! Screw threads a hole can carry: the sizes, the limits of the hole each is
//! cut in, and the clearance holes that go with them.
//!
//! A solid holds a plain cylinder where a tapped hole will be, so the kernel
//! cannot know a thread is there: it can only say which threads the hole
//! SUITS. A 6.8 hole suits M8, and also 5/16-24; it may as well be a plain
//! hole. [`threads_a_hole_suits`] lists every one, and a person decides.
//!
//! What "suits" means is not a list of drills (shops drill M8 at 6.7, 6.8 or
//! 6.9) but the limits the standards set for the hole itself, the minor
//! diameter of the internal thread:
//! * metric, class 6H (ISO 965-1): from `d - 1.0825 P` up to that plus the
//!   tolerance `TD1`, tabulated by pitch;
//! * unified, class 2B (ASME B1.1): the same lower limit, and the tolerance
//!   by the standard's formula in the pitch and the diameter.
//!
//! Clearance holes are ISO 273 (identical: IS 1821:1987).

use serde::{Deserialize, Serialize};

use crate::units::LengthUnit;

/// `1.25 H` of the 60 degree profile, per unit of pitch: what the minor
/// diameter is smaller than the major by.
const MINOR_BELOW_MAJOR: f64 = 1.082_531_754_730_548;

const INCH: f64 = 25.4;

/// Slack when a measured diameter is compared with a limit, mm: the rounding
/// of a size carried through a file, far below any tolerance here.
const MEASURED: f64 = 1e-6;

/// Which family of threads a size belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadSeries {
    /// ISO 261 coarse pitch: written without its pitch, `M8`.
    MetricCoarse,
    /// ISO 261 fine pitch: `M8 × 1`.
    MetricFine,
    /// Unified coarse: `1/4-20 UNC`.
    Unc,
    /// Unified fine: `1/4-28 UNF`.
    Unf,
}

/// One standard thread size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadSize {
    pub series: ThreadSeries,
    /// As written on a drawing: `M8`, `M8 × 1`, `1/4-20 UNC`.
    pub designation: String,
    /// Major diameter, mm.
    pub major: f64,
    /// Pitch, mm.
    pub pitch: f64,
}

/// ISO 261 coarse threads (first and second choice): diameter, pitch.
const METRIC_COARSE: [(f64, f64); 25] = [
    (1.6, 0.35),
    (2.0, 0.4),
    (2.5, 0.45),
    (3.0, 0.5),
    (3.5, 0.6),
    (4.0, 0.7),
    (5.0, 0.8),
    (6.0, 1.0),
    (7.0, 1.0),
    (8.0, 1.25),
    (10.0, 1.5),
    (12.0, 1.75),
    (14.0, 2.0),
    (16.0, 2.0),
    (18.0, 2.5),
    (20.0, 2.5),
    (22.0, 2.5),
    (24.0, 3.0),
    (27.0, 3.0),
    (30.0, 3.5),
    (33.0, 3.5),
    (36.0, 4.0),
    (39.0, 4.0),
    (42.0, 4.5),
    (48.0, 5.0),
];

/// The ISO 262 selection of fine threads for screws and nuts.
const METRIC_FINE: [(f64, f64); 17] = [
    (8.0, 1.0),
    (10.0, 1.0),
    (10.0, 1.25),
    (12.0, 1.25),
    (12.0, 1.5),
    (14.0, 1.5),
    (16.0, 1.5),
    (18.0, 1.5),
    (20.0, 1.5),
    (20.0, 2.0),
    (22.0, 1.5),
    (24.0, 2.0),
    (27.0, 2.0),
    (30.0, 2.0),
    (33.0, 2.0),
    (36.0, 3.0),
    (39.0, 3.0),
];

/// ISO 965-1, minor diameter tolerance `TD1` of an internal thread, grade 6:
/// pitch in mm, tolerance in micrometres.
const TD1_GRADE_6: [(f64, f64); 18] = [
    (0.35, 100.0),
    (0.4, 112.0),
    (0.45, 125.0),
    (0.5, 140.0),
    (0.6, 160.0),
    (0.7, 180.0),
    (0.8, 200.0),
    (1.0, 236.0),
    (1.25, 265.0),
    (1.5, 300.0),
    (1.75, 335.0),
    (2.0, 375.0),
    (2.5, 450.0),
    (3.0, 500.0),
    (3.5, 560.0),
    (4.0, 600.0),
    (4.5, 670.0),
    (5.0, 710.0),
];

/// Unified sizes: name, major diameter (inch), threads per inch coarse, fine.
const UNIFIED: [(&str, f64, f64, f64); 16] = [
    ("#4", 0.112, 40.0, 48.0),
    ("#5", 0.125, 40.0, 44.0),
    ("#6", 0.138, 32.0, 40.0),
    ("#8", 0.164, 32.0, 36.0),
    ("#10", 0.19, 24.0, 32.0),
    ("1/4", 0.25, 20.0, 28.0),
    ("5/16", 0.3125, 18.0, 24.0),
    ("3/8", 0.375, 16.0, 24.0),
    ("7/16", 0.4375, 14.0, 20.0),
    ("1/2", 0.5, 13.0, 20.0),
    ("9/16", 0.5625, 12.0, 18.0),
    ("5/8", 0.625, 11.0, 18.0),
    ("3/4", 0.75, 10.0, 16.0),
    ("7/8", 0.875, 9.0, 14.0),
    ("1", 1.0, 8.0, 12.0),
    ("1 1/4", 1.25, 7.0, 12.0),
];

/// ISO 273: thread diameter, then the fine, medium and coarse clearance hole.
const CLEARANCE: [(f64, [f64; 3]); 25] = [
    (1.6, [1.7, 1.8, 2.0]),
    (2.0, [2.2, 2.4, 2.6]),
    (2.5, [2.7, 2.9, 3.1]),
    (3.0, [3.2, 3.4, 3.6]),
    (3.5, [3.7, 3.9, 4.2]),
    (4.0, [4.3, 4.5, 4.8]),
    (5.0, [5.3, 5.5, 5.8]),
    (6.0, [6.4, 6.6, 7.0]),
    (7.0, [7.4, 7.6, 8.0]),
    (8.0, [8.4, 9.0, 10.0]),
    (10.0, [10.5, 11.0, 12.0]),
    (12.0, [13.0, 13.5, 14.5]),
    (14.0, [15.0, 15.5, 16.5]),
    (16.0, [17.0, 17.5, 18.5]),
    (18.0, [19.0, 20.0, 21.0]),
    (20.0, [21.0, 22.0, 24.0]),
    (22.0, [23.0, 24.0, 26.0]),
    (24.0, [25.0, 26.0, 28.0]),
    (27.0, [28.0, 30.0, 32.0]),
    (30.0, [31.0, 33.0, 35.0]),
    (33.0, [34.0, 36.0, 38.0]),
    (36.0, [37.0, 39.0, 42.0]),
    (39.0, [40.0, 42.0, 45.0]),
    (42.0, [43.0, 45.0, 48.0]),
    (48.0, [50.0, 52.0, 56.0]),
];

impl ThreadSize {
    fn metric(series: ThreadSeries, (major, pitch): (f64, f64)) -> Self {
        let designation = match series {
            ThreadSeries::MetricFine => format!("M{major} \u{00D7} {pitch}"),
            _ => format!("M{major}"),
        };
        Self {
            series,
            designation,
            major,
            pitch,
        }
    }

    fn unified(series: ThreadSeries, name: &str, major: f64, tpi: f64) -> Self {
        let tail = match series {
            ThreadSeries::Unf => "UNF",
            _ => "UNC",
        };
        Self {
            series,
            designation: format!("{name}-{tpi} {tail}"),
            major: major * INCH,
            pitch: INCH / tpi,
        }
    }

    /// The class a hole of this series is made to when nobody says otherwise.
    pub fn usual_class(&self) -> &'static str {
        match self.series {
            ThreadSeries::MetricCoarse | ThreadSeries::MetricFine => "6H",
            ThreadSeries::Unc | ThreadSeries::Unf => "2B",
        }
    }

    /// Basic minor diameter of the internal thread, mm.
    pub fn minor(&self) -> f64 {
        self.major - MINOR_BELOW_MAJOR * self.pitch
    }

    /// The smallest and largest hole this thread is cut in (class 6H or 2B),
    /// mm. `None` for a pitch the metric table does not hold.
    pub fn hole_limits(&self) -> Option<(f64, f64)> {
        let tolerance = match self.series {
            ThreadSeries::MetricCoarse | ThreadSeries::MetricFine => {
                TD1_GRADE_6
                    .iter()
                    .find(|(p, _)| (p - self.pitch).abs() < 1e-9)?
                    .1
                    * 1e-3
            }
            ThreadSeries::Unc | ThreadSeries::Unf => {
                let (d, p) = (self.major / INCH, self.pitch / INCH);
                let least = 0.25 * p - 0.4 * p * p;
                let t = if d < 0.25 {
                    (0.05 * p.powf(2.0 / 3.0) + 0.03 * p / d - 0.002).clamp(least, 0.394 * p)
                } else {
                    least
                };
                t * INCH
            }
        };
        Some((self.minor(), self.minor() + tolerance))
    }

    /// Can this thread be cut in a hole of `diameter`?
    pub fn suits(&self, diameter: f64) -> bool {
        self.hole_limits()
            .is_some_and(|(lo, hi)| diameter >= lo - MEASURED && diameter <= hi + MEASURED)
    }

    /// Is `diameter` an ISO 273 clearance hole for a screw of this size? The
    /// standard is metric, so a unified size has none here.
    pub fn is_clearance(&self, diameter: f64) -> bool {
        CLEARANCE
            .iter()
            .filter(|(d, _)| (d - self.major).abs() < 1e-9)
            .any(|(_, holes)| holes.iter().any(|h| (h - diameter).abs() < MEASURED))
    }
}

/// Every standard thread, coarse before fine, metric before unified.
pub fn standard_threads() -> Vec<ThreadSize> {
    use ThreadSeries::*;
    let coarse = METRIC_COARSE.map(|t| ThreadSize::metric(MetricCoarse, t));
    let fine = METRIC_FINE.map(|t| ThreadSize::metric(MetricFine, t));
    let unc = UNIFIED.map(|(n, d, c, _)| ThreadSize::unified(Unc, n, d, c));
    let unf = UNIFIED.map(|(n, d, _, f)| ThreadSize::unified(Unf, n, d, f));
    let mut all = Vec::with_capacity(coarse.len() + fine.len() + unc.len() + unf.len());
    all.extend(coarse);
    all.extend(fine);
    all.extend(unc);
    all.extend(unf);
    all
}

/// The standard thread written `designation`, whatever its spacing, its
/// multiplication sign or its case: `M8x1`, `m8 X 1`, `1/4-20unc`. A coarse
/// metric thread may be written with its pitch: `M8 × 1.25`.
pub fn parse_thread(designation: &str) -> Option<ThreadSize> {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| if c == '\u{00D7}' { 'x' } else { c })
            .collect::<String>()
            .to_lowercase()
    };
    let asked = plain(designation);
    standard_threads().into_iter().find(|t| {
        plain(&t.designation) == asked
            || (t.series == ThreadSeries::MetricCoarse
                && format!("m{}x{}", t.major, t.pitch) == asked)
    })
}

/// Every standard thread a hole of `diameter` suits, coarse first.
pub fn threads_a_hole_suits(diameter: f64) -> Vec<ThreadSize> {
    standard_threads()
        .into_iter()
        .filter(|t| t.suits(diameter))
        .collect()
}

/// A statement that a hole is NOT tapped, though its size suits a thread: the
/// answer that closes the question about it. Nothing is printed for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlainHole {
    /// Has a person confirmed it? Until then the question stays open.
    #[serde(default)]
    pub confirmed: bool,
}

/// A person's statement that a hole is tapped: the thread, its class, and how
/// deep the full thread runs. The kernel never makes one by itself; it checks
/// that the thread can be cut in the hole it is claimed for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadClaim {
    /// The thread as [`standard_threads`] writes it: `M8`, `1/4-20 UNC`.
    pub designation: String,
    /// Tolerance class: `6H`, `2B`.
    pub class: String,
    /// Depth of full thread from the entry face, mm; `None` when the thread
    /// runs through with the hole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<f64>,
    /// Has a person confirmed it? Until then it is a proposal: listed among
    /// the part's open questions, never printed as the hole's thread.
    #[serde(default)]
    pub confirmed: bool,
}

impl ThreadClaim {
    /// The claim for a thread written in any usual way, in `class` or the
    /// series' usual one. `Err` says what is wrong with it.
    pub fn new(designation: &str, class: Option<&str>, depth: Option<f64>) -> Result<Self, String> {
        let size = parse_thread(designation)
            .ok_or_else(|| format!("'{designation}' is not a standard metric or unified thread"))?;
        let claim = Self {
            // The case of a metric class is its meaning: 6H is a hole, 6g a screw.
            class: class.unwrap_or(size.usual_class()).trim().replace('b', "B"),
            designation: size.designation,
            depth,
            confirmed: false,
        };
        claim.check()?;
        Ok(claim)
    }

    /// The same claim, decided by a person (`true`) or still a proposal.
    pub fn with_confirmed(self, confirmed: bool) -> Self {
        Self { confirmed, ..self }
    }

    /// The standard size claimed.
    pub fn size(&self) -> Option<ThreadSize> {
        parse_thread(&self.designation)
    }

    /// Is this a thread that exists, in a class internal threads have, with a
    /// depth that is a length?
    pub fn check(&self) -> Result<(), String> {
        let size = self
            .size()
            .ok_or_else(|| format!("'{}' is not a standard thread", self.designation))?;
        // ISO 965-1: internal threads are grade 4 to 8 in position G or H.
        // ASME B1.1: 1B, 2B, 3B.
        let class = self.class.as_bytes();
        let known = match size.series {
            ThreadSeries::MetricCoarse | ThreadSeries::MetricFine => {
                matches!(class, [b'4'..=b'8', b'G' | b'H'])
            }
            ThreadSeries::Unc | ThreadSeries::Unf => matches!(class, [b'1'..=b'3', b'B']),
        };
        if !known {
            return Err(format!(
                "'{}' is not a class of internal thread for {}; the usual one is {}",
                self.class,
                size.designation,
                size.usual_class()
            ));
        }
        match self.depth {
            Some(d) if !(d.is_finite() && d > 0.0) => {
                Err("the depth of thread must be a positive length".to_string())
            }
            _ => Ok(()),
        }
    }

    /// Why this thread cannot be cut in a hole of `diameter`; `None` when it can.
    pub fn misfit(&self, diameter: f64) -> Option<String> {
        let Some((lo, hi)) = self.size().and_then(|s| s.hole_limits()) else {
            return Some(format!("{} has no tabulated hole", self.designation));
        };
        (diameter < lo - MEASURED || diameter > hi + MEASURED).then(|| {
            format!(
                "{} is cut in a hole of {lo:.3} to {hi:.3} mm; this one is {diameter:.3}",
                self.designation
            )
        })
    }

    /// As inked beside the hole: `M8 - 6H`, `M8 - 6H ↧ 16.00`.
    pub fn label(&self, unit: LengthUnit) -> String {
        let thread = format!("{} - {}", self.designation, self.class);
        match self.depth {
            None => thread,
            Some(d) => format!("{thread} \u{21A7} {}", unit.format_len_bare(d)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(n: &str) -> ThreadSize {
        parse_thread(n).unwrap_or_else(|| panic!("{n} is a standard thread"))
    }

    /// Published limits of the hole (ISO 965-2 and ASME B1.1 tables), typed
    /// here apart from the formulas and the tolerance table above.
    #[test]
    fn the_hole_limits_are_the_published_ones() {
        for (n, lo, hi) in [
            ("M3", 2.459, 2.599),
            ("M4", 3.242, 3.422),
            ("M5", 4.134, 4.334),
            ("M6", 4.917, 5.153),
            ("M8", 6.647, 6.912),
            ("M10", 8.376, 8.676),
            ("M12", 10.106, 10.441),
            ("M16", 13.835, 14.210),
            ("M20", 17.294, 17.744),
            ("M24", 20.752, 21.252),
            ("M8x1", 6.917, 7.153),
            ("M10x1.25", 8.647, 8.912),
        ] {
            let (a, b) = named(n).hole_limits().expect(n);
            assert!(
                (a - lo).abs() < 1e-3 && (b - hi).abs() < 1e-3,
                "{n}: {a} {b}"
            );
        }
        for (n, lo, hi) in [
            ("#8-32 UNC", 0.130, 0.139),
            ("#10-24 UNC", 0.145, 0.156),
            ("1/4-20 UNC", 0.196, 0.207),
            ("1/4-28 UNF", 0.211, 0.220),
            ("5/16-18 UNC", 0.252, 0.265),
            ("1/2-13 UNC", 0.417, 0.434),
        ] {
            let (a, b) = named(n).hole_limits().expect(n);
            let near = |x: f64, y: f64| (x / INCH - y).abs() < 1e-3;
            assert!(near(a, lo) && near(b, hi), "{n}: {} {}", a / INCH, b / INCH);
        }
    }

    /// The tolerance table against the formulas ISO 965-1 derives it from
    /// (it rounds to preferred numbers, never by more than 5 %).
    #[test]
    fn the_tolerance_table_follows_the_iso_formula() {
        for (p, t) in TD1_GRADE_6 {
            let f = if p < 1.0 {
                433.0 * p - 190.0 * p.powf(1.22)
            } else {
                230.0 * p.powf(0.7)
            };
            assert!(
                (t / f - 1.0).abs() < 0.05,
                "pitch {p}: table {t}, formula {f}"
            );
        }
    }

    /// Every size has limits, in order, below its major diameter; and every
    /// drill the shops use for it falls inside them.
    #[test]
    fn every_thread_has_limits_and_takes_its_usual_drills() {
        for t in standard_threads() {
            let (lo, hi) = t.hole_limits().unwrap_or_else(|| panic!("{t:?}"));
            assert!(lo < hi && hi < t.major, "{t:?}");
        }
        for (n, drills) in [
            ("M3", vec![2.5]),
            ("M4", vec![3.3]),
            ("M5", vec![4.2]),
            ("M6", vec![5.0, 5.1]),
            ("M8", vec![6.7, 6.8, 6.9]),
            ("M10", vec![8.5]),
            ("M12", vec![10.2]),
            ("M16", vec![14.0]),
            ("M20", vec![17.5]),
            ("1/4-20 UNC", vec![0.201 * INCH]),
            ("5/16-18 UNC", vec![0.257 * INCH]),
            ("3/8-16 UNC", vec![0.3125 * INCH]),
            ("#8-32 UNC", vec![0.136 * INCH]),
        ] {
            for d in drills {
                assert!(named(n).suits(d), "{n} is drilled {d}");
            }
        }
    }

    /// One size, several readings: all are listed, none is chosen.
    #[test]
    fn a_hole_lists_every_thread_it_suits() {
        let names = |d: f64| -> Vec<String> {
            threads_a_hole_suits(d)
                .into_iter()
                .map(|t| t.designation)
                .collect()
        };
        assert_eq!(names(6.8), ["M8", "5/16-24 UNF"]);
        assert_eq!(names(5.0), ["M6", "1/4-20 UNC"]);
        assert!(names(6.6).iter().all(|n| n != "M8"), "{:?}", names(6.6));
        assert!(names(9.0).iter().all(|n| n != "M10"), "{:?}", names(9.0));
    }

    #[test]
    fn a_designation_is_read_however_it_is_typed() {
        for n in ["M8x1", "m8 X 1", "M8 \u{00D7} 1"] {
            assert_eq!(named(n).pitch, 1.0, "{n}");
        }
        assert_eq!(named("M8 x 1.25"), named("M8"));
        assert_eq!(named("1/4-20unc").designation, "1/4-20 UNC");
        for n in ["M8x1.1", "M9", "", "8"] {
            assert_eq!(parse_thread(n), None, "{n}");
        }
    }

    #[test]
    fn clearance_holes_are_iso_273() {
        for d in [8.4, 9.0, 10.0] {
            assert!(named("M8").is_clearance(d) && named("M8x1").is_clearance(d));
        }
        assert!(!named("M8").is_clearance(8.5));
        assert!(!named("1/4-20 UNC").is_clearance(6.6));
    }

    #[test]
    fn a_claim_is_checked_and_written_the_standard_way() {
        let c = ThreadClaim::new("m8x1", None, Some(16.0)).expect("a claim");
        assert_eq!(
            c.label(LengthUnit::Millimetre),
            "M8 \u{00D7} 1 - 6H \u{21A7} 16.00"
        );
        let c = ThreadClaim::new("1/4-20 UNC", Some("3b"), None).expect("a claim");
        assert_eq!(c.label(LengthUnit::Inch), "1/4-20 UNC - 3B");
        for (n, class, depth) in [
            ("M9", None, None),
            ("M8", Some("2B"), None),
            ("M8", Some("6g"), None),
            ("M8", Some("9H"), None),
            ("1/4-20 UNC", Some("6H"), None),
            ("M8", None, Some(0.0)),
            ("M8", None, Some(f64::NAN)),
        ] {
            assert!(
                ThreadClaim::new(n, class, depth).is_err(),
                "{n} {class:?} {depth:?}"
            );
        }
    }

    #[test]
    fn a_claim_says_why_a_hole_cannot_take_it() {
        let c = ThreadClaim::new("M8", None, None).expect("a claim");
        assert_eq!(c.misfit(6.8), None);
        for d in [6.6, 7.0] {
            let why = c.misfit(d).expect("a misfit");
            assert!(why.contains("6.647 to 6.912"), "{why}");
        }
    }
}

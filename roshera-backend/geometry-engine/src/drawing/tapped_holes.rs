//! Which of a part's holes could be tapped, and what speaks for it.
//!
//! STEP and most models hold a plain cylinder where a thread will be cut. A
//! sheet that prints `6× Ø6.80 THRU` for six M8 holes is true in every value
//! and still scraps the part: nobody taps them. The kernel cannot decide it
//! either, a 6.8 hole may just as well be a plain one. So this module only
//! reads: for every hole, the threads its size suits
//! ([`crate::gdt::thread::threads_a_hole_suits`]) with the evidence the part
//! itself gives. A person confirms, or the sheet keeps the measured size and
//! asks.
//!
//! The evidence, each a measured fact stated in words:
//! * a clearance hole of the same screw on the same axis, in the same part
//!   (a split clamp) -- as a counterbore of the same stack or as another hole;
//! * a countersink at the mouth that just clears the thread, the lead-in a
//!   tapped hole has;
//! * several holes of the same size: fasteners come in patterns.

use serde::{Deserialize, Serialize};

use super::hole_features::HoleStack;
use crate::gdt::thread::{standard_threads, threads_a_hole_suits, ThreadSeries, ThreadSize};

/// Two axes are one when their directions agree this closely.
const PARALLEL: f64 = 1.0 - 1e-9;

/// A mouth wider than this many major diameters is a countersink for a screw
/// head, not a thread's lead-in.
const LEAD_IN: f64 = 1.25;

/// One thread a hole could carry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadReading {
    pub thread: ThreadSize,
    /// What the part shows in its favour, in words. Empty: the size alone.
    pub evidence: Vec<String>,
}

/// Every reading of one hole, the best supported first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TappedHoleQuestion {
    /// The hole's index in [`super::hole_features::HoleFeatures::stacks`].
    pub stack: usize,
    /// Its measured diameter, mm.
    pub diameter: f64,
    pub readings: Vec<ThreadReading>,
    /// The screws this is an ISO 273 clearance hole for: the other thing a
    /// hole of this size may be, a plain one the screw passes through.
    pub clears: Vec<String>,
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Do two holes share an axis, within `tol`?
fn coaxial(a: &HoleStack, b: &HoleStack, tol: f64) -> bool {
    if dot(a.axis, b.axis).abs() < PARALLEL {
        return false;
    }
    let d: [f64; 3] = std::array::from_fn(|k| b.entry_point[k] - a.entry_point[k]);
    let along = dot(d, a.axis);
    (dot(d, d) - along * along).max(0.0).sqrt() <= tol
}

/// The coarse metric screws a hole of `diameter` is a clearance hole for.
fn screws_cleared(diameter: f64) -> Vec<String> {
    standard_threads()
        .into_iter()
        .filter(|t| t.series == ThreadSeries::MetricCoarse && t.is_clearance(diameter))
        .map(|t| t.designation)
        .collect()
}

fn evidence(stacks: &[HoleStack], i: usize, t: &ThreadSize, tol: f64) -> Vec<String> {
    let s = &stacks[i];
    let mut out = Vec::new();
    if let Some(c) = &s.counterbore {
        if t.is_clearance(c.diameter) {
            out.push(format!(
                "it continues a \u{00D8}{} hole, the clearance hole for {}",
                c.diameter, t.designation
            ));
        }
    }
    if let Some(o) = stacks
        .iter()
        .enumerate()
        .find(|(k, o)| *k != i && t.is_clearance(o.diameter) && coaxial(s, o, tol))
        .map(|(_, o)| o)
    {
        out.push(format!(
            "a \u{00D8}{} hole on the same axis is the clearance hole for {}",
            o.diameter, t.designation
        ));
    }
    if let Some(c) = &s.countersink {
        if c.diameter >= t.major - tol && c.diameter <= LEAD_IN * t.major {
            out.push(format!(
                "its mouth opens to \u{00D8}{}, the lead-in of a tapped hole",
                c.diameter
            ));
        }
    }
    out
}

/// The holes that could be tapped, in stack order; a hole no standard thread
/// suits is not listed. `tol` is the length two axes may be apart and still
/// be one.
pub fn tapped_hole_questions(stacks: &[HoleStack], tol: f64) -> Vec<TappedHoleQuestion> {
    let coarse =
        |t: &ThreadSize| matches!(t.series, ThreadSeries::MetricCoarse | ThreadSeries::Unc);
    stacks
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let mut readings: Vec<ThreadReading> = threads_a_hole_suits(s.diameter)
                .into_iter()
                .map(|thread| {
                    let mut evidence = evidence(stacks, i, &thread, tol);
                    let like = stacks
                        .iter()
                        .filter(|o| (o.diameter - s.diameter).abs() <= tol)
                        .count();
                    if like > 1 && coarse(&thread) {
                        evidence.push(format!("the part has {like} holes of this size"));
                    }
                    ThreadReading { thread, evidence }
                })
                .collect();
            // Best supported first; the sort is stable, so equals stay coarse
            // before fine and metric before unified.
            readings.sort_by_key(|r| std::cmp::Reverse(r.evidence.len()));
            (!readings.is_empty()).then_some(TappedHoleQuestion {
                stack: i,
                diameter: s.diameter,
                readings,
                clears: screws_cleared(s.diameter),
            })
        })
        .collect()
}

/// What the notes of a sheet ask about its holes: one line for each thread
/// proposed and not confirmed, with the size and the number of holes it is
/// for. Confirming the proposal or taking it back answers it.
pub(crate) fn open_questions(stacks: &[HoleStack]) -> Vec<String> {
    let mut asked: Vec<(String, usize)> = Vec::new();
    for s in stacks {
        let Some(claim) = &s.proposed else { continue };
        let what = format!(
            "{} TAPPED {} - {}",
            s.drill_label, claim.designation, claim.class
        );
        match asked.iter_mut().find(|(w, _)| *w == what) {
            Some((_, n)) => *n += 1,
            None => asked.push((what, 1)),
        }
    }
    asked
        .into_iter()
        .map(|(what, n)| match n {
            1 => format!("{what}: PROPOSED, TO BE CONFIRMED."),
            _ => format!("{n}\u{00D7} {what}: PROPOSED, TO BE CONFIRMED."),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::hole_features::{Counterbore, Countersink};

    fn hole(diameter: f64, x: f64) -> HoleStack {
        HoleStack {
            diameter,
            through: true,
            depth: None,
            counterbore: None,
            countersink: None,
            drill_point_deg: None,
            axis: [0.0, 0.0, -1.0],
            entry_point: [x, 0.0, 10.0],
            drill_faces: vec![],
            entry_faces: vec![],
            floor_faces: vec![],
            drill_label: String::new(),
            depth_label: String::new(),
            entry_label: String::new(),
            thread: None,
            proposed: None,
        }
    }

    fn asked(stacks: &[HoleStack]) -> Vec<TappedHoleQuestion> {
        tapped_hole_questions(stacks, 1e-6)
    }

    /// Six 6.8 holes: M8 first, 5/16-24 still listed, nothing decided.
    #[test]
    fn a_tap_drill_size_is_a_question_with_every_reading() {
        let stacks: Vec<HoleStack> = (0..6).map(|i| hole(6.8, 20.0 * i as f64)).collect();
        let q = asked(&stacks);
        assert_eq!(q.len(), 6);
        let names: Vec<&str> = q[0]
            .readings
            .iter()
            .map(|r| r.thread.designation.as_str())
            .collect();
        assert_eq!(names, ["M8", "5/16-24 UNF"]);
        assert!(q[0].readings[0].evidence[0].contains("6 holes"));
    }

    /// Sizes no thread is cut in ask nothing.
    #[test]
    fn a_plain_hole_asks_nothing() {
        assert!(asked(&[hole(7.3, 0.0), hole(20.0, 60.0)]).is_empty());
    }

    /// A Ø9 hole takes M10 x 1, but is first of all what an M8 screw passes.
    #[test]
    fn a_clearance_size_is_said_to_be_one() {
        let q = asked(&[hole(9.0, 0.0), hole(6.8, 30.0)]);
        assert_eq!(q[0].readings[0].thread.designation, "M10 \u{00D7} 1");
        assert_eq!(q[0].clears, ["M8"]);
        assert!(q[1].clears.is_empty());
    }

    /// A clearance hole on the same axis speaks for the screw it clears, from
    /// either side and as a counterbore; one beside it does not.
    #[test]
    fn a_clearance_hole_on_the_axis_is_evidence() {
        let mut other_side = hole(9.0, 0.0);
        other_side.axis = [0.0, 0.0, 1.0];
        other_side.entry_point = [0.0, 0.0, -10.0];
        let q = asked(&[hole(6.8, 0.0), other_side]);
        assert_eq!(q[0].readings[0].thread.designation, "M8");
        assert!(q[0].readings[0].evidence[0].contains("same axis"));
        assert!(q[0].readings[1].evidence.is_empty());

        let mut stepped = hole(6.8, 0.0);
        stepped.counterbore = Some(Counterbore {
            diameter: 9.0,
            depth: 5.0,
        });
        assert!(asked(&[stepped])[0].readings[0].evidence[0].contains("continues"));

        let q = asked(&[hole(6.8, 0.0), hole(9.0, 30.0)]);
        assert!(q[0].readings.iter().all(|r| r.evidence.is_empty()));
    }

    /// A small chamfer at the mouth is a lead-in; a screw head's is not.
    #[test]
    fn a_lead_in_is_evidence_and_a_head_countersink_is_not() {
        let mouth = |d: f64| {
            let mut h = hole(6.8, 0.0);
            h.countersink = Some(Countersink {
                diameter: d,
                angle_deg: 90.0,
            });
            asked(&[h])[0].readings[0].evidence.len()
        };
        assert_eq!((mouth(8.4), mouth(16.0), mouth(7.0)), (1, 0, 0));
    }

    /// Evidence outranks the coarse-first order.
    #[test]
    fn the_best_supported_reading_comes_first() {
        // 8.8 suits M10 x 1.25 alone of the metric sizes; 5.1 suits M6 and
        // 1/4-20: only M6 has a clearance hole on the axis.
        let q = asked(&[hole(5.1, 0.0), hole(6.6, 0.0)]);
        assert_eq!(q[0].readings[0].thread.designation, "M6");
        assert_eq!(q[0].readings[0].evidence.len(), 1);
        assert_eq!(q[0].readings[1].thread.designation, "1/4-20 UNC");
    }
}

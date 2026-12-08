// Standards as policies (spec 2026-11-30 section 4).
//
// Each rule carries:
//   @id       the policy id a refusal cites;
//   @clause   the clause it encodes;
//   @concept  the drawing concept it constrains (the ontology's
//             StandardRule CONSTRAINS edge, generated from this file);
//   @summary  the rule in one line.
// A rule is added only when the fact it needs is one the kernel ALREADY
// computes on the candidate sheet; a rule that would need a new fact waits
// for that fact.
//
// This rule's fact: the layout check's `redundant_dimension` findings
// (geometry-engine drawing/verify.rs `check_redundant_dimensions`), counted
// on the sheet before and on the candidate. The kernel counts only the
// dimensions the sheet STATES: one marked as a reference (inked in
// parentheses, tolerance kind "reference") or suppressed is not a second
// statement, for a person or an agent alike.
//
// A PERSON at a login session may proceed despite this rule with a stated
// reason (the request's `waiver_reason`; the waiver is recorded in the audit
// log as `policy.waived`, with the reason and this id). An agent may not, nor
// a person's API key (a script). Its clause is the one the
// kernel's own dedup pass cites (drawing/dimensioning.rs, "Each feature
// dimensioned exactly once ... (ISO 129-1 §5.1)"); the standard's text was
// not re-read for this rule.
@id("std.iso129_1.dimension_once")
@clause("ISO 129-1 §5.1")
@concept("Dimension")
@summary("A change may not state again a dimension the sheet already states.")
forbid (
    principal,
    action in [
        Roshera::Action::"annotate_dimension",
        Roshera::Action::"set_projection",
        Roshera::Action::"set_sheet",
        Roshera::Action::"layout",
        Roshera::Action::"add_view",
        Roshera::Action::"remove_view",
        Roshera::Action::"update_view",
        Roshera::Action::"add_dimension",
        Roshera::Action::"reattach_dimension",
        Roshera::Action::"restore_dimension",
        Roshera::Action::"restyle_dimensions",
        Roshera::Action::"count_dimensions"
    ],
    resource
)
when { context.redundant_after > context.redundant_before }
unless {
    principal is Roshera::Human && context.waiver_given && context.logged_in
};

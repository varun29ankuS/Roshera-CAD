// Authority: who may change a drawing.
//
// Varun, 11-24 / spec 2026-11-30 section 4: an agent may arrange, choose and
// suppress with a reason; it may not change a value without a person's
// confirmation; nobody may make a sheet unsound.
//
// Every refusal is a `forbid` with an `@id`, so a refusal can always name the
// rule that made it (a default deny names none).

// A person may do any drawing action.
@id("authority.human_may_edit")
permit (principal is Roshera::Human, action, resource);

// An agent may use every drawing action; the forbids below narrow it.
@id("authority.agent_may_arrange")
permit (
    principal is Roshera::Agent,
    action in [
        Roshera::Action::"set_dimension",
        Roshera::Action::"annotate_dimension",
        Roshera::Action::"set_projection",
        Roshera::Action::"set_sheet",
        Roshera::Action::"layout",
        Roshera::Action::"rename",
        Roshera::Action::"set_title_block",
        Roshera::Action::"mould",
        Roshera::Action::"make_drawing",
        Roshera::Action::"add_view",
        Roshera::Action::"remove_view",
        Roshera::Action::"update_view",
        Roshera::Action::"delete_drawing",
        Roshera::Action::"add_dimension",
        Roshera::Action::"reattach_dimension",
        Roshera::Action::"delete_dimension",
        Roshera::Action::"restore_dimension",
        Roshera::Action::"restyle_dimensions",
        Roshera::Action::"count_dimensions"
    ],
    resource
);

// An agent changes a part's value only with a person's confirmation: from
// its drawing (set_dimension) or in its history (mould) alike.
@id("authority.agent_value_needs_human")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"set_dimension", Roshera::Action::"mould"],
    resource
)
when { context.changes_value }
unless { context.human_confirmed };

// Resketching or deleting a feature changes the part: a person's act. (No
// approval request opens for these yet; the agent asks the person in its
// own words.)
@id("authority.agent_part_edit_needs_human")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"resketch", Roshera::Action::"suppress_feature"],
    resource
);

// An agent's suppression carries its reason.
@id("authority.agent_suppression_needs_reason")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"annotate_dimension", Roshera::Action::"layout"],
    resource
)
when { context.suppresses && !context.reason_given };

// Approving a sheet is a person's act.
@id("authority.agent_cannot_approve")
forbid (
    principal is Roshera::Agent,
    action == Roshera::Action::"set_title_block",
    resource
)
when { context.sets_approval };

// Only a person confirms a change: approving one, or approving or declining
// an agent's request for one.
@id("authority.approval_is_human")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"create_approval", Roshera::Action::"decide_approval"],
    resource
);

// Approvals come only from an interactive person session: a credential that
// is an API key (a script, a service) cannot approve, even one minted for a
// person.
@id("authority.approval_needs_interactive_session")
forbid (
    principal,
    action in [Roshera::Action::"create_approval", Roshera::Action::"decide_approval"],
    resource
)
unless { context.interactive };

// Four-eyes (an installation's option, off by default: ROSHERA_FOUR_EYES):
// the person deciding a request is not the user under whom it was made.
@id("authority.four_eyes")
forbid (
    principal,
    action == Roshera::Action::"decide_approval",
    resource
)
when { context.four_eyes && context.decider_is_requester };

// Nobody commits a change that makes a sound sheet unsound. Not waivable.
// Adding a view is not judged by it: a view adds no stated fact, so it can
// make nothing on the sheet untrue; what it can do is show a part whose
// sizes the sheet does not state YET (the certificate counts that omission
// as unsound), which is every sheet built view by view. The answer's
// feedback reports it (completeness and soundness before -> after). A sheet that is
// already unsound (an import, a part edited since) stays editable, so the
// edit that fixes it is not refused. The dimension tools are judged by it:
// an added, reattached, restyled, counted or restored dimension is a stated
// fact (an annotation's precision too: a value rounded past the oracle
// prints a size the part does not have).
@id("authority.no_unsound_commit")
forbid (
    principal,
    action in [
        Roshera::Action::"annotate_dimension",
        Roshera::Action::"set_projection",
        Roshera::Action::"set_sheet",
        Roshera::Action::"layout",
        Roshera::Action::"remove_view",
        Roshera::Action::"update_view",
        Roshera::Action::"add_dimension",
        Roshera::Action::"reattach_dimension",
        Roshera::Action::"delete_dimension",
        Roshera::Action::"restore_dimension",
        Roshera::Action::"restyle_dimensions",
        Roshera::Action::"count_dimensions"
    ],
    resource
)
when { context.sound_before && !context.sound_after };

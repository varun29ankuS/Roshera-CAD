// Authority: who may change a drawing.
//
// Varun, 11-24 / spec 2026-11-30 section 4: an agent may arrange, choose and
// suppress with a reason; it may not change a value without a person's
// confirmation; nobody may make a sheet unsound.
//
// Every refusal is a `forbid` with an `@id`, so a refusal can always name the
// rule that made it (a default deny names none).

// A person may do any drawing action -- except ship a known defect, which
// one rule decides, in policies/release.cedar (so two permits cannot drift).
@id("authority.human_may_edit")
permit (principal is Roshera::Human, action, resource)
unless { action == Roshera::Action::"ship_known_defect" };

// An agent may use every drawing action; the forbids below narrow it.
@id("authority.agent_may_arrange")
permit (
    principal is Roshera::Agent,
    action in [
        Roshera::Action::"set_dimension",
        Roshera::Action::"annotate_dimension",
        Roshera::Action::"set_projection",
        Roshera::Action::"set_sheet",
        Roshera::Action::"set_scheme",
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
        Roshera::Action::"count_dimensions",
        Roshera::Action::"set_notes"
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

// A PERSON changes a part's value only from a login session. A credential
// minted for a person but used as an API key is a script (rules audit B4,
// 2026-12-08): without this, any key minted Human -- and the dev bypass
// credential every header-less caller gets -- passed as a person.
@id("authority.person_value_needs_login")
forbid (
    principal is Roshera::Human,
    action in [Roshera::Action::"set_dimension", Roshera::Action::"mould"],
    resource
)
when { context.changes_value }
unless { context.logged_in };

// Resketching or deleting a feature changes the part: a person's act. (No
// approval request opens for these yet; the agent asks the person in its
// own words.)
@id("authority.agent_part_edit_needs_human")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"resketch", Roshera::Action::"suppress_feature"],
    resource
);

// ...and a person's act from a login session, never from a script.
@id("authority.person_part_edit_needs_login")
forbid (
    principal is Roshera::Human,
    action in [Roshera::Action::"resketch", Roshera::Action::"suppress_feature"],
    resource
)
unless { context.logged_in };

// An agent's suppression carries its reason.
@id("authority.agent_suppression_needs_reason")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"annotate_dimension", Roshera::Action::"layout"],
    resource
)
when { context.suppresses && !context.reason_given };

// Approving a sheet (or withdrawing its approval) is a person's act. The
// approver written is the login's, never text a caller sends (rules audit
// B5, 2026-12-08: `approved_by` was free text, so an agent forbidden to
// approve could still have a person's name written by someone else's call).
@id("authority.sheet_approval_is_human")
forbid (
    principal is Roshera::Agent,
    action == Roshera::Action::"approve_sheet",
    resource
);

// ...and a person's act at a login session: not an API key, not the dev
// bypass credential.
@id("authority.sheet_approval_needs_login")
forbid (
    principal,
    action == Roshera::Action::"approve_sheet",
    resource
)
unless { context.logged_in };

// Only a person confirms a change: approving one, or approving or declining
// an agent's request for one.
@id("authority.approval_is_human")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"create_approval", Roshera::Action::"decide_approval"],
    resource
);

// Approvals come only from a person SIGNED IN: approving a change, or an
// agent's request for one, is a person's signature. Neither an API key (a
// script, a service, even one minted for a person) nor the dev bypass
// credential (ROSHERA_DEV_INSECURE with no valid credential) gives it
// (decision (a), Varun 2026-12-08). Tier 1: no installation permit lifts it.
@id("authority.approval_needs_interactive_session")
forbid (
    principal,
    action in [Roshera::Action::"create_approval", Roshera::Action::"decide_approval"],
    resource
)
unless { context.logged_in };

// Four-eyes (an installation's option, off by default: ROSHERA_FOUR_EYES):
// the person deciding a request is not the user under whom it was made; and
// an approval is not used by the user who decided it (rules audit B7: a
// person's DIRECT approval, presented by their own agent, was one person's
// change). Read at use, from the approval record's decider.
@id("authority.four_eyes")
forbid (
    principal,
    action in [
        Roshera::Action::"decide_approval",
        Roshera::Action::"set_dimension",
        Roshera::Action::"mould"
    ],
    resource
)
when {
    context.four_eyes &&
    ((context has decider_is_requester && context.decider_is_requester) ||
     (context has approver_is_user && context.approver_is_user))
};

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
        Roshera::Action::"set_scheme",
        Roshera::Action::"layout",
        Roshera::Action::"remove_view",
        Roshera::Action::"update_view",
        Roshera::Action::"add_dimension",
        Roshera::Action::"reattach_dimension",
        Roshera::Action::"delete_dimension",
        Roshera::Action::"restore_dimension",
        Roshera::Action::"restyle_dimensions",
        Roshera::Action::"count_dimensions",
        Roshera::Action::"set_notes"
    ],
    resource
)
when { context.sound_before && !context.sound_after };

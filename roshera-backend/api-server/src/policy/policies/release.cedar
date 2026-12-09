// Release: who may ship an artifact the kernel KNOWS is defective.
//
// The kernel measures (`soundness_reading` of every solid an export carries,
// the sheet's layout check); this file decides who may proceed on those
// facts (rules audit B8, 2026-12-08). The escapes `acknowledge_unsound` (a
// solid verified unsound) and `acknowledge_layout_issues` (a sheet whose
// layout check fails) used to be flags any caller could set, an agent
// included. Shipping a known defect is a release decision: a person's.
//
// An agent is NOT permitted -- deliberately by the absence of a permit, not
// by a forbid, because Cedar's forbid always beats a permit: an installation
// that wants agents to export known-defective DRAFTS for a person to review
// adds its own permit beside this file, for example
//
//     @id("installation.agent_may_ship_draft")
//     permit (principal is Roshera::Agent,
//             action == Roshera::Action::"ship_known_defect", resource);
//
// and the shipped bundle's answer to an agent is Cedar's default deny, which
// the refusal names (`default_deny`) with this file in its hint. What is NOT
// decided here: an UNVERIFIED solid (no current soundness answer) is refused
// on every export route with no escape -- that is a kernel fact (`verify_part`
// is one cheap call), never a policy.

// A person may ship a known defect (a draft for review, a deliberate
// inspection sheet), with the escape on the request. This is the ONE permit
// that lets a person ship one (`authority.human_may_edit` leaves this action
// out, so the two cannot drift).
@id("release.person_may_ship_known_defect")
permit (
    principal is Roshera::Human,
    action == Roshera::Action::"ship_known_defect",
    resource
);

// ...signed in. Shipping what the kernel knows is defective is a person's
// signature (tier 1, spec 12.6a: only a person signed in signs): a person's
// API key is a script, and the dev bypass credential (ROSHERA_DEV_INSECURE
// with no valid credential) is nobody's login. Scoped to persons: an agent's
// answer stays Cedar's default deny, which an installation's draft-export
// permit (above) may lift.
@id("release.known_defect_needs_login")
forbid (
    principal is Roshera::Human,
    action == Roshera::Action::"ship_known_defect",
    resource
)
unless { context.logged_in };

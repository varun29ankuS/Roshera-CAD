// GD&T: datums, feature control frames and size tolerances (rules audit
// B10, 2026-12-08; workflows doc: "datums and key characteristics are
// proposed, never decided ... release waits on a person's confirmation").
//
// Anyone may author GD&T. Who CONFIRMS it is decided here, and the same
// decision sets what an authored item is recorded as: an item made by a
// principal who may confirm it is recorded `confirmed`; anyone else's is
// recorded `proposed`, and stays so until a person confirms it.

// An agent may designate datums, author frames and set size tolerances:
// what it makes is recorded `proposed`.
@id("gdt.agent_may_propose")
permit (
    principal is Roshera::Agent,
    action in [
        Roshera::Action::"designate_datum",
        Roshera::Action::"author_fcf",
        Roshera::Action::"set_tolerance"
    ],
    resource
);

// Confirming GD&T is a person's act.
@id("gdt.confirmation_is_human")
forbid (
    principal is Roshera::Agent,
    action == Roshera::Action::"confirm_gdt",
    resource
);

// ...at a login session: never an API key, never the dev bypass credential.
@id("gdt.confirmation_needs_login")
forbid (
    principal,
    action == Roshera::Action::"confirm_gdt",
    resource
)
unless { context.logged_in };

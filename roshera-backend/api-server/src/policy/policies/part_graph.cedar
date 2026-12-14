// The part graph: who may approve a target, waive a node of it, build for a
// node of it, or end a node's build -- decided on facts the kernel MEASURES
// (the target certificate's degrees of freedom, the target hash, the
// approval in the audit log), never on what the caller says (vault spec
// 2026-12-07-part-graph-design.md D7; Varun 2026-12-08: the kernel measures,
// the policy decides, so an installation can read, audit and tune it).

// A person may do every part-graph action; the forbids below narrow it.
@id("part_graph.human_may_act")
permit (
    principal is Roshera::Human,
    action in [
        Roshera::Action::"approve_target",
        Roshera::Action::"waive_target_node",
        Roshera::Action::"build_tagged_node",
        Roshera::Action::"complete_target_node",
        Roshera::Action::"build_untagged_geometry",
        Roshera::Action::"truncate_history",
        Roshera::Action::"clear_history"
    ],
    resource
);

// An agent builds for a node and ends a node's build; it never approves or
// waives (part_graph.approval_is_human).
@id("part_graph.agent_may_build")
permit (
    principal is Roshera::Agent,
    action in [
        Roshera::Action::"build_tagged_node",
        Roshera::Action::"complete_target_node",
        Roshera::Action::"build_untagged_geometry"
    ],
    resource
);

// Only a person approves a target or waives a node of it.
@id("part_graph.approval_is_human")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"approve_target", Roshera::Action::"waive_target_node"],
    resource
);

// Approvals and waivers come only from a person LOGGED IN: a verified login
// session. Neither an API key (a script, a service, even one minted for a
// person) nor the dev bypass credential (ROSHERA_DEV_INSECURE, which every
// header-less caller gets) can give one -- login is on for these two acts
// even when the rest of the server runs without it (D7).
@id("part_graph.approval_needs_interactive_session")
forbid (
    principal,
    action in [Roshera::Action::"approve_target", Roshera::Action::"waive_target_node"],
    resource
)
unless { context.logged_in };

// A target is approved only when it is fully defined: zero degrees of freedom
// and no issue (one target, one geometry within tolerance).
@id("part_graph.approve_needs_fully_defined")
forbid (
    principal,
    action == Roshera::Action::"approve_target",
    resource
)
unless { context.target_fully_defined };

// The approval names the target the person looked at: its hash must be the
// target's hash now.
@id("part_graph.approve_needs_current_hash")
forbid (
    principal,
    action == Roshera::Action::"approve_target",
    resource
)
unless { context.hash_is_current };

// A call made for a node builds only against an approved target, and the
// approval must be of the target as it is now (an amendment voids it).
@id("part_graph.build_needs_approved_target")
forbid (
    principal,
    action == Roshera::Action::"build_tagged_node",
    resource
)
unless { context.target_approved_current };

// A call made for a node names a node the target has.
@id("part_graph.build_needs_known_node")
forbid (
    principal,
    action in [Roshera::Action::"build_tagged_node", Roshera::Action::"complete_target_node"],
    resource
)
unless { context.node_in_target };

// A waiver carries the person's reason.
@id("part_graph.waiver_needs_reason")
forbid (
    principal,
    action == Roshera::Action::"waive_target_node",
    resource
)
unless { context.has_reason };

// On a part whose target a person has approved, every geometry change the
// AGENT makes is made for a node of it: an untagged change is geometry no
// node accounts for (unplanned, D4), and it breaks the graph's progress. A
// core rule (tier 1): a `forbid`, so no installation permit lifts it -- an
// agent that needs an untargeted change amends the target or takes the
// change to a branch. A person is never held to it: they have no node to
// name and must not be locked out of their own part (Varun 2026-12-14); their
// change is listed as unplanned geometry, for the agent to explain.
@id("part_graph.targeted_part_needs_tag")
forbid (
    principal is Roshera::Agent,
    action == Roshera::Action::"build_untagged_geometry",
    resource
)
when { context.target_approved_current };

// Rewriting the main history (truncating or clearing it) is a person's act,
// never an agent's: no installation rule can lift this. Off main, no shipped
// rule permits an agent either (Cedar's default deny); an installation with
// an Explore mode may add its own permit for branches other than main, e.g.
//     permit (principal is Roshera::Agent,
//             action in [Roshera::Action::"truncate_history",
//                        Roshera::Action::"clear_history"], resource)
//     when { !context.on_main };
// which this forbid still overrides on main.
@id("part_graph.history_rewrite_needs_person")
forbid (
    principal is Roshera::Agent,
    action in [Roshera::Action::"truncate_history", Roshera::Action::"clear_history"],
    resource
)
when { context.on_main };

// History that holds a target is never cut: a target changes by amendment,
// and a different build is a branch (D2).
@id("part_graph.history_keeps_target")
forbid (
    principal,
    action in [Roshera::Action::"truncate_history", Roshera::Action::"clear_history"],
    resource
)
when { context.drops_target_events };
/**
 * kb_lookup — the tiered engineering knowledge base as ONE MCP tool (vault
 * policy KB, Research/2026-07-31-policy-knowledge-base.md §1.1).
 *
 * The load-bearing surface decision: this tool is registered in the FULL table
 * ONLY — never added to CORE_SURFACE / MINIMAL_SURFACE (surface.ts). Its
 * marginal cost on the resident minimal surface is therefore ZERO; discovery
 * rides find_tool's existing ranking, dispatch rides invoke — the funnel the
 * surface already pays for. test/kb_lookup.mjs pins the minimal bill to its
 * pre-kb_lookup measurement so this placement cannot silently regress.
 *
 * Three kinds, one delivery mechanism:
 *   pack      (Tier 1) — one process's DFM pack: the doc's RETRIEVAL CHUNK +
 *              kernel_certified_rules + the exact dfm_check pack arg (or null
 *              when the kernel cannot check the process at all — §3.0 honesty
 *              table). Uncertified guidance is MARKED uncertified in the
 *              payload; an agent can never present shop practice as a kernel
 *              verdict (the GD&T certified-vs-design-intent split, applied to
 *              manufacturing knowledge).
 *   playbook  (Tier 2) — one feature type's build playbook + tool_sequence of
 *              real MCP tool names in order.
 *   reference (Tier 3) — cited data lookups (kb_reference.ts). Every answer is
 *              {value, source}; [V]/conflicting items refuse by name.
 *
 * No fetch, no backend dependency: the knowledge base is compiled data. All
 * responses echo kind/key and carry token_estimate (ceil(len/4), the same
 * proxy registry.ts/estimateTokens and the kernel registry use).
 */

import { z } from "zod";
import type { ToolHost } from "../registry.js";
import { ok } from "../core.js";
import { typedErrorResult } from "../gates.js";
import { PACK_CHUNKS, PLAYBOOK_CHUNKS } from "./kb_data.js";
import { referenceLookup, REFERENCE_KEYS } from "./kb_reference.js";
import { workedExample } from "./kb_examples.js";

/** ceil(chars/4) — the house token proxy, applied to a chunk or payload. */
const tokensOf = (s: string): number => Math.ceil(s.length / 4);

// ─── Tier-1 pack metadata (doc §3.0 honesty table, verified against the
//     kernel: RulePackId in dfm/report.rs, dfm_check's enum in inspect.ts) ───

type KernelPresence = "certified" | "schema_slot_no_rules" | "none";

interface PackMeta {
  dfm_check_pack_arg: string | null;
  kernel_certified_rules: string[];
  kernel_presence: KernelPresence;
  section: string;
  /** Set when the vault chunk `text` predates the kernel pack: says which
   *  of the two an agent must believe. */
  text_status?: string;
}

const TEXT_PREDATES_PACK =
  "text predates the kernel pack (2026-11-22): where it says this process has no rules or cannot " +
  "be run through dfm_check, that is out of date — kernel_certified_rules and dfm_check_pack_arg are " +
  "authoritative; the vendor numbers in the text remain uncertified practice [P]";

const CERT_TEXT: Record<KernelPresence, string> = {
  certified:
    "kernel-certified ONLY for the rules in kernel_certified_rules (dfm_check verdicts); every other number in text is vendor/published practice [P] — state it, never claim it was checked",
  schema_slot_no_rules:
    "NOT kernel-certified: a RulePackId schema slot exists but ZERO rules are implemented and dfm_check cannot run this pack — all guidance is vendor rule-of-thumb [P], never a kernel verdict",
  none:
    "NOT kernel-certified: no kernel presence at all (no RulePackId, no dfm_check enum value) — all guidance is vendor rule-of-thumb [P], never a kernel verdict",
};

const PACK_META: Record<string, PackMeta> = {
  fdm: {
    dfm_check_pack_arg: "fdm",
    kernel_certified_rules: ["fdm.overhang", "fdm.min_wall", "fdm.min_bore", "fdm.trapped_volume"],
    kernel_presence: "certified",
    section: "§3.1",
  },
  injection_molding: {
    dfm_check_pack_arg: "injection_molding",
    kernel_certified_rules: ["mold.draft", "mold.side_action", "mold.trapped_core", "mold.sharp_internal_corner"],
    kernel_presence: "certified",
    section: "§3.2",
  },
  sla: { dfm_check_pack_arg: null, kernel_certified_rules: [], kernel_presence: "none", section: "§3.3" },
  sls: { dfm_check_pack_arg: null, kernel_certified_rules: [], kernel_presence: "none", section: "§3.4" },
  // The kernel's process packs (dfm/packs/{cnc,sheet,casting}.rs, 2026-11-22).
  // The guidance chunk text is the vault doc's, verbatim (test pins it
  // byte-identical); where that text predates these packs, the
  // kernel_certified_rules list and `certification` here are authoritative.
  cnc_3_axis: {
    dfm_check_pack_arg: "cnc_3_axis",
    kernel_certified_rules: [
      "cnc.internal_corner_radius",
      "cnc.corner_reach",
      "cnc.hole_depth_ratio",
      "cnc.min_hole_diameter",
      "cnc.standard_drill_size",
      "cnc.blind_hole_floor",
      "cnc.hole_access",
      "cnc.min_wall",
    ],
    kernel_presence: "certified",
    section: "§3.5",
    text_status: TEXT_PREDATES_PACK,
  },
  cnc_5_axis: { dfm_check_pack_arg: null, kernel_certified_rules: [], kernel_presence: "none", section: "§3.6" },
  sheet_metal: {
    dfm_check_pack_arg: "sheet_metal",
    kernel_certified_rules: [
      "sheet.uniform_thickness",
      "sheet.bend_radius",
      "sheet.hole_to_edge",
      "sheet.hole_to_bend",
      "sheet.flange_length",
      "sheet.developable",
    ],
    kernel_presence: "certified",
    section: "§3.7",
    text_status: TEXT_PREDATES_PACK,
  },
  casting: {
    dfm_check_pack_arg: "casting",
    kernel_certified_rules: [
      "cast.draft",
      "cast.min_wall",
      "cast.max_wall",
      "cast.internal_fillet",
      "cast.cored_hole",
      "cast.side_core",
      "cast.trapped_core",
    ],
    kernel_presence: "certified",
    section: "§3.8",
    text_status: TEXT_PREDATES_PACK,
  },
};

// ─── Tier-2 playbook metadata: the canonical tool path, in order (doc §4).
//     test/kb_lookup.mjs asserts every name resolves in the live table. ──────

interface PlaybookMeta {
  tool_sequence: string[];
  section: string;
  certification: string;
}

const PLAYBOOK_CERT_DEFAULT =
  "design guidance; only the named tool verdicts (psketch_certify, dfm_check, gdt_fcf, verify_part) are kernel-certified — sizing rules and process couplings quoted in text are practice [P], not verdicts";

const PLAYBOOK_META: Record<string, PlaybookMeta> = {
  hole: {
    tool_sequence: [
      "kb_lookup", "psketch_begin", "psketch_add_entity", "psketch_constrain",
      "psketch_certify", "psketch_extrude", "boolean", "section_view",
      "dfm_check", "gdt_fcf", "verify_part",
    ],
    section: "§4.1",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  boss: {
    tool_sequence: [
      "kb_lookup", "psketch_begin", "psketch_add_entity", "psketch_constrain",
      "psketch_certify", "psketch_extrude", "boolean", "dfm_check",
      "section_view", "mass_properties", "verify_part",
    ],
    section: "§4.2",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  rib: {
    tool_sequence: [
      "plane_from_face", "psketch_begin", "psketch_add_entity", "psketch_constrain",
      "psketch_certify", "psketch_extrude", "boolean", "dfm_check",
      "measure_faces", "verify_part",
    ],
    section: "§4.3",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  gusset: {
    tool_sequence: [
      "psketch_begin", "psketch_add_entity", "psketch_constrain", "psketch_certify",
      "psketch_extrude", "boolean", "dfm_check", "measure_faces", "verify_part",
    ],
    section: "§4.4",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  bearing_seat: {
    tool_sequence: [
      "kb_lookup", "label_create", "psketch_begin", "psketch_add_entity",
      "psketch_constrain", "psketch_certify", "psketch_extrude", "boolean",
      "gdt_datum", "gdt_fcf", "measure_faces", "verify_part",
    ],
    section: "§4.5",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  flange: {
    tool_sequence: [
      "psketch_begin", "psketch_add_entity", "psketch_constrain", "psketch_certify",
      "psketch_extrude", "drill_pattern", "fillet_edges", "gdt_datum",
      "gdt_fcf", "dfm_check", "verify_part",
    ],
    section: "§4.6",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  bolt_pattern: {
    tool_sequence: [
      "kb_lookup", "drill_pattern", "label_create", "gdt_datum", "gdt_fcf",
      "dfm_check", "verify_part",
    ],
    section: "§4.7",
    certification: PLAYBOOK_CERT_DEFAULT,
  },
  snap_fit: {
    tool_sequence: [
      "psketch_begin", "psketch_add_entity", "psketch_constrain", "psketch_certify",
      "psketch_extrude", "boolean", "dfm_check", "measure_faces",
      "mass_properties", "verify_part",
    ],
    section: "§4.8",
    certification:
      "NO kernel/analyzer backing for snap-fit function anywhere in dfm/ — retention force is not kernel-verifiable today; only the generic tool verdicts named in text (dfm_check(fdm) overhang/min_wall, verify_part) are certified",
  },
  // dimensioning — added 2026-08-01, not vault-doc-sourced (see kb_data.ts comment).
  dimensioning: {
    tool_sequence: [
      "kb_lookup", "psketch_begin", "psketch_add_entity", "psketch_constrain",
      "psketch_certify", "label_create", "gdt_datum", "gdt_fcf", "gdt_report",
      "verify_part",
    ],
    section: "§4.9",
    certification:
      "gdt_fcf verdicts (flatness, perpendicularity, parallelism, position — RFS only, NO MMC/LMC modifier today) are kernel-certified exact B-Rep measurements via gdt_datum + gdt_fcf. psketch_certify's DOF0 gate certifies dimension COMPLETENESS (no under- or over-constraint), not scheme correctness. The choice of datum/baseline vs chain vs ordinate, ISO 2768 general tolerances, and which faces are functional is drafting judgement captured in the model — real, but NOT a kernel verdict.",
  },
  // The drafting skill — added 2026-11-19, not vault-doc-sourced (see kb_data.ts).
  manufacturing_drawing: {
    tool_sequence: [
      "ask_choice", "kb_lookup", "verify_part", "gdt_datum", "gdt_fcf", "make_drawing",
      "drawing_read_semantics", "drawing_dimensions", "iso286_limits",
      "drawing_set_dimension", "drawing_dimension_properties", "drawing_set_projection",
      "drawing_set_sheet", "drawing_scheme",
      "drawing_set_title", "drawing_query", "drawing_spaces", "drawing_look",
      "drawing_move_dimension", "drawing_align", "drawing_move_view",
      "drawing_reattach_leader", "drawing_remove_view", "drawing_remove_dimension",
      "drawing_export_sheet",
    ],
    section: "drafting skill 2026-11-19",
    certification:
      "kernel verdicts: the sheet certificate (every inked value re-measured against the live part; omissions listed), the layout quality report (overlaps, off-sheet, crossings), ISO 286 limits from the tables, gdt_fcf verdicts (RFS). NOT kernel verdicts: the purpose, which features are functional, the datum choice, the view choice, the general tolerance class, the sheet-size rule's aesthetics, and balloon numbering — drafting judgement, stated as intent.",
  },
  // PART-FAMILY playbooks — added 2026-11-18, not vault-doc-sourced (see
  // kb_data.ts). Each also serves a worked_example (kb_examples.ts).
  aerofoil_section: {
    tool_sequence: [
      "ask_choice", "kb_lookup", "timeline_checkpoint", "cad_program", "psketch_begin",
      "psketch_add_entity", "psketch_extrude", "verify_part", "verify_claim",
      "point_query", "ray_query", "gdt_datum", "gdt_fcf", "dfm_check",
    ],
    section: "part family 2026-11-18",
    certification:
      "kernel verdicts: verify_part soundness, verify_claim on the volume (the kernel built the polygon that was sent), point_query distances at the probe points (the as-built section's measured distance from the analytic profile THERE), ray_query walls, gdt_fcf verdicts, dfm_check(fdm) when printed. NOT kernel verdicts: the deviation between probes (the generator's dense-sample bound), the profile itself (a faceted polygon, never exact), a blunt trailing edge (a named departure from the designation), any non-FDM process, and aerodynamic performance — never claimed.",
  },
  sheet_metal_bracket: {
    tool_sequence: [
      "ask_choice", "kb_lookup", "timeline_checkpoint", "cad_program", "psketch_begin",
      "psketch_add_entity", "psketch_extrude", "select_edge", "fillet_edges", "ray_query",
      "select_face", "measure_faces", "create_cylinder", "boolean_many", "verify_part", "verify_claim",
      "part_features", "gdt_datum", "gdt_fcf",
    ],
    section: "part family 2026-11-18",
    certification:
      "kernel verdicts: verify_part soundness, ray_query bend radii, measure_faces bend angle, verify_claim volume, part_features hole sizes, gdt_fcf verdicts. NOT kernel verdicts: the flat-pattern length (bend_allowance with the engineer's K — no unfold op exists), springback, bend-angle tolerance, relief need, and every sheet_metal pack number (dfm_check cannot run that pack).",
  },
  mounting_plate: {
    tool_sequence: [
      "ask_choice", "kb_lookup", "timeline_checkpoint", "cad_program", "create_box",
      "select_edge", "fillet_edges", "create_cylinder", "boolean_many", "verify_part",
      "part_features", "verify_claim", "gdt_datum", "gdt_fcf",
    ],
    section: "part family 2026-11-18",
    certification:
      "kernel verdicts: verify_part soundness, part_features hole sizes, verify_claim volume, gdt_fcf flatness and position per hole (RFS), dfm_check when FDM. NOT kernel verdicts: ISO 2768 general tolerances, edge-distance adequacy (a table comparison against EN 1993-1-8, not a load rating), threads, surface finish, and CNC/laser/waterjet process rules.",
  },
  // The strength-study skill (2026-11-24, authored in kb_data.ts): the staged
  // study walked through with the person -- held once here instead of being
  // repeated in every sim_* tool's purpose.
  strength_study: {
    tool_sequence: [
      "verify_part", "sim_session", "guide_attention", "sim_mesh", "ask_choice",
      "sim_materials", "sim_setup", "ask_choice", "sim_static",
    ],
    section: "strength-study skill 2026-11-24",
    certification:
      "kernel verdicts: the set-up check (the part cannot move under the supports; the loads are consistent), the force balance, the mesh-to-mesh convergence and the solved-on-the-approved-mesh check. Engine results (Gmsh mesh, CalculiX solve) are interim engines' numbers, named as such. NOT verdicts: the supports, loads, material and safety factor (the person's facts), a TYPICAL yield (indicative only), and fatigue, buckling, contact, plasticity, dynamics and temperature -- never claimed.",
  },
  // Concept-board skills (2026-11-27, authored in kb_data.ts). The concepts
  // playbook's worked example is kb_concepts.ts.
  concepts: {
    tool_sequence: [
      "kb_lookup", "blackboard_add_entry", "ask_choice", "timeline_checkpoint", "cad_program",
      "create_box", "select_edge", "fillet_edges", "create_cylinder", "create_cone",
      "psketch_begin", "psketch_add_entity", "psketch_extrude", "boolean", "boolean_many",
      "verify_part", "verify_claim",
    ],
    section: "concept-board skill 2026-11-27",
    certification:
      "kernel verdicts: only for the BUILT concept -- each program op's certificate, verify_part soundness, verify_claim on the volume. NOT kernel verdicts: the concept itself (a proposal, never a part), every number on the card (estimates that name their basis; the board's volume and mass by sampling the sketch's field), the load-path and maker views (heuristics), and the sketch's blend (a round union, not the kernel's fillet).",
  },
  pov: {
    tool_sequence: ["blackboard_add_entry", "ray_query", "point_query", "section_view", "dfm_check", "mass_properties"],
    section: "concept-board skill 2026-11-27",
    certification:
      "kernel verdicts: ray_query, point_query, section_view, dfm_check(fdm) and mass_properties on a BUILT part. NOT kernel verdicts: every view on a concept card -- the load path (straight load-to-support lines, no stiffness or stress), milling reach (a straight tool along Z, no cutter radius or reach) and FDM overhang (a 45 degree rule) -- each labelled estimate.",
  },
  explain_with_maths: {
    tool_sequence: ["blackboard_add_entry", "kb_lookup", "mass_properties", "ray_query", "measure_faces", "section_view"],
    section: "concept-board skill 2026-11-27",
    certification:
      "kernel verdicts: the measurements quoted from mass_properties, ray_query and measure_faces on a built part, and section_view's cut. NOT kernel verdicts: a hand derivation (an estimate with its stated model), reference values (cited data), and any figure not drawn from the recipe or the kernel -- which is never used.",
  },
};

const KB_DOC = "policy KB (vault Research/2026-07-31-policy-knowledge-base.md)";

export function registerKbTools(server: ToolHost): void {
  server.tool(
    "kb_lookup",
    "Tiered engineering KNOWLEDGE BASE — retrieve, don't hold (policy KB " +
      "2026-07-31). kind 'pack' = one manufacturing process's DFM pack (fdm, " +
      "sla, sls, injection_molding, cnc_3_axis, cnc_5_axis, sheet_metal, " +
      "casting): guidance chunk + kernel_certified_rules + the exact dfm_check " +
      "pack arg, or null with the guidance MARKED uncertified when the kernel " +
      "cannot check that process. kind 'playbook' = one feature type's build " +
      "playbook (hole, boss, rib, gusset, bearing_seat, flange, bolt_pattern, " +
      "snap_fit, dimensioning — datums vs chains, size vs location, one " +
      "dimension per DOF, ASME Y14.5/ISO 129 practice) with tool_sequence of " +
      "real MCP tools in order; part-family playbooks (aerofoil_section, " +
      "sheet_metal_bracket, mounting_plate) also carry a worked_example; " +
      "manufacturing_drawing = the drafting skill (purpose, ISO sheet/views/" +
      "dimensions/tolerances, the review loop) — read it BEFORE make_drawing; " +
      "strength_study = the staged FEA study walked through with the person " +
      "(mesh, set-up, run, report) — read it BEFORE sim_mesh. kind " +
      "'reference' = cited engineering data: clearance_hole (bolt clearance " +
      "diameter, ISO 273), tap_drill (tap drill size for a thread), " +
      "general_tolerance (ISO 2768 band), fit_class (ISO 286 hole/shaft fit " +
      "e.g. H7/g6 for a bearing_seat), thread_spec (pitch + tap drill + " +
      "clearance in one record), standard_stock, bend_allowance (sheet-metal " +
      "K-factor), drill_size (nearest standard drill), flange_dims (pipe " +
      "flange OD/thickness/bolt-circle/bolt-count/bolt-hole/raised-face for " +
      "ASME B16.5 Class 150 NPS 1/2-8 or EN 1092-1 PN16 DN15-200 — refuses " +
      "outside that transcribed range), naca_profile (NACA 4-digit section " +
      "points + measured faceting), bolt_edge_distance (EN 1993-1-8). Every answer carries " +
      "{value, source} — NEVER a bare number; open house questions and " +
      "conflicting vendor data REFUSE by name instead of defaulting.",
    {
      kind: z
        .enum(["pack", "playbook", "reference"])
        .describe("pack = Tier-1 process pack; playbook = Tier-2 feature playbook; reference = Tier-3 cited data lookup"),
      key: z
        .string()
        .min(1)
        .describe("pack: process name (e.g. 'fdm'); playbook: feature type (e.g. 'hole'); reference: data function (e.g. 'clearance_hole')"),
      args: z
        .record(z.any())
        .optional()
        .describe("reference kind only: the data function's parameters, e.g. {fastener:'M6', class:'close'} or {nominal_mm:20, fit:'H7/g6'}"),
    },
    async ({ kind, key, args }) => {
      const k = key.toLowerCase().trim();

      if (kind === "pack") {
        const text = PACK_CHUNKS[k];
        const meta = PACK_META[k];
        if (text === undefined || meta === undefined) {
          return typedErrorResult({
            kind, key: k, refused: true,
            reason: `unknown process pack '${k}' — the KB covers exactly the ${Object.keys(PACK_CHUNKS).length} processes listed; anything else is a sourcing question, not a guess`,
            valid_keys: Object.keys(PACK_CHUNKS),
          });
        }
        return ok({
          kind, key: k,
          text,
          kernel_certified_rules: meta.kernel_certified_rules,
          dfm_check_pack_arg: meta.dfm_check_pack_arg,
          kernel_presence: meta.kernel_presence,
          certified: meta.kernel_presence === "certified",
          certification: CERT_TEXT[meta.kernel_presence],
          ...(meta.text_status ? { text_status: meta.text_status } : {}),
          source: `${KB_DOC} ${meta.section}; in-chunk provenance tags ([P] vendor/published, kernel rule ids) apply per line`,
          token_estimate: tokensOf(text),
        });
      }

      if (kind === "playbook") {
        const text = PLAYBOOK_CHUNKS[k];
        const meta = PLAYBOOK_META[k];
        if (text === undefined || meta === undefined) {
          return typedErrorResult({
            kind, key: k, refused: true,
            reason: `unknown playbook '${k}' — the KB covers exactly the ${Object.keys(PLAYBOOK_CHUNKS).length} feature and part-family playbooks listed`,
            valid_keys: Object.keys(PLAYBOOK_CHUNKS),
          });
        }
        // token_estimate stays the chunk's own (ceil(len/4) of `text`, pinned
        // per playbook in test/kb_lookup.mjs); a part family's worked example
        // is billed separately so the agent sees what opening it costs.
        const example = workedExample(k);
        return ok({
          kind, key: k,
          text,
          tool_sequence: meta.tool_sequence,
          certification: meta.certification,
          source: meta.section.startsWith("§") ? `${KB_DOC} ${meta.section}` : `roshera-mcp kb_data.ts (${meta.section}; not vault-doc-sourced)`,
          token_estimate: tokensOf(text),
          ...(example === null
            ? {}
            : "refused" in example
              ? { worked_example: null, worked_example_refused: example.reason }
              : { worked_example: example, worked_example_token_estimate: tokensOf(JSON.stringify(example)) }),
        });
      }

      // kind === "reference"
      const result = referenceLookup(k, (args ?? {}) as Record<string, unknown>);
      const payload: Record<string, unknown> = {
        kind, key: k,
        ...result,
        ...("refused" in result
          ? {}
          : {
              certification:
                "reference data (published standard / vendor table / published formula, per source) — NOT a kernel measurement or verdict",
            }),
      };
      payload.token_estimate = tokensOf(JSON.stringify(payload));
      // A refused reference lookup is a failed call (no value was given):
      // the same error shape as the pack/playbook refusals above.
      return "refused" in result ? typedErrorResult(payload) : ok(payload);
    },
  );
}

export { REFERENCE_KEYS };

/**
 * Side-effect-free assembly of the tool table + the surface-selection policy —
 * shared by index.ts (which mounts + serves) and the test suite (which asserts
 * the flip, ranking, and validation parity without starting a server).
 *
 * Importing this module registers nothing on any live MCP server and opens no
 * transport; it only builds the in-memory table.
 */

import { ToolTable, RegisteredTool, estimateTokens, setShapeTools } from "./registry.js";
import { registerMetaTools } from "./metatools.js";
import { Workbench, registerWorkbenchTool } from "./workbench.js";
import { registerCadProgram } from "./cad_program.js";
import { registerPerceptionTools } from "./tools/perception.js";
import { registerInspectTools } from "./tools/inspect.js";
import { registerQueryTools } from "./tools/queries.js";
import { registerCreateTools } from "./tools/create.js";
import { registerModifyTools } from "./tools/modify.js";
import { registerPsketchTools } from "./tools/psketch.js";
import { registerIoTools } from "./tools/io.js";
import { registerTimelineTools } from "./tools/timeline.js";
import { registerBlackboardTools } from "./tools/blackboard.js";
import { registerLabelTools } from "./tools/labels.js";
import { registerLensTools } from "./tools/lens.js";
import { registerServedTools, loadCheckedInDefs, type ServedRegistry } from "./served.js";
import { registerGdtTools } from "./tools/gdt.js";
import { registerDrawingTools } from "./tools/drawing.js";
import { registerDrawingHandsTools } from "./tools/drawing_hands.js";
import { registerDrawingSheetTools } from "./tools/drawing_sheet.js";
import { registerDrawingDimensionTools } from "./tools/drawing_dimensions.js";
import { registerDrawingEditsTool } from "./tools/drawing_edits.js";
import { registerGuidanceTools } from "./tools/guidance.js";
import { registerPartGraphTools } from "./part_graph_tools.js";
import { registerKbTools } from "./tools/kb.js";
import { registerOntologyTools } from "./tools/ontology.js";

/**
 * The core modeling + perception verbs always in the default surface, plus the
 * two composition/attention tools (workbench, cad_program) added in S3/S4 — all
 * always exposed in minimal mode so a bench switch and a certified program are
 * one predictable call away.
 *
 * MEMBERSHIP CRITERION (2026-08-01): residency is earned by how often a tool is
 * REACHED FOR, not by how important it is. A non-resident tool costs a
 * find_tool round-trip to discover — and on the live provider a round-trip
 * replays ~33k tokens of context regardless of how trivial the lookup was — so
 * the surface should hold the highest-frequency verbs per token of schema, and
 * nothing else. The long tail loses no capability: find_tool/describe_tool/
 * invoke reach every table entry in every mode (the S2 guarantee).
 */
export const CORE_SURFACE = [
  "create_box",
  "create_cylinder",
  "create_sphere",
  // create_cone REMOVED from residency (2026-08-01): the least reached-for
  // creation verb — standalone cones are rare in mechanical parts (conical
  // features arrive as chamfers/countersinks on existing geometry, or as one
  // revolve call), and at 245 schema tokens it cost more than boolean or
  // render_part while being asked for a fraction as often. Still fully
  // reachable via find_tool/invoke, exactly like shell/fillet_edges/
  // chamfer_edges, which are also bench:"core" tools without residency.
  "boolean",
  "revolve",
  "get_part",
  "list_parts",
  "render_part",
  "scene_view",
  "section_view",
  "verify_part",
  "mass_properties",
  "delete_part",
  "clear_parts",
  "workbench",
  "cad_program",
  // The agent→human notebook write verb stays in the default surface so every
  // agent knows the channel exists; list/edit/clear live in the labels bench.
  "blackboard_add_entry",
  // timeline_checkpoint ADDED to residency (2026-08-01): policy mandates a
  // named-intent checkpoint before the FIRST mutating call of every feature,
  // so it is reached for at least once per feature — more often than most
  // residents — yet the single most-mandated call was the most expensive to
  // reach (a discovery round-trip). 157 schema tokens; with create_cone's 245
  // removed the swap is net −88 and the count stays 21. The rest of the
  // timeline bench (history/branch/merge/scrub) stays behind workbench
  // ('timeline') — those are session-shaped, not per-feature. index.ts
  // already handles a core∩bench member (the blackboard_add_entry precedent):
  // mounted enabled, excluded from benchHandles so a bench switch never
  // disables it.
  "timeline_checkpoint",
  // The whole psketch_* family ADDED to residency (2026-08-10, decided):
  // solver-backed sketching is a per-feature workflow (begin -> add_entity xN
  // -> constrain -> solve -> certify/dof -> op -> extrude/revolve), so a
  // sketch touches this family multiple times per feature -- every one of
  // those calls used to pay a ~33k-token find_tool round-trip (the live
  // provider replays full context on every meta-tool hop) for a ~700-
  // token/turn cost, just to reach a tool that was going to be reached for
  // again a few calls later. Making the family resident kills that round-trip
  // at the root instead of caching around it. index.ts's core-bench handling
  // (the blackboard_add_entry precedent above) is generic over any name in
  // BOTH CORE_SURFACE and a switchable bench, so psketch_* needs no special-
  // casing there: mounted enabled once, excluded from benchHandles, never
  // disabled by a workbench switch away from 'sketch'. find_tool/describe_tool
  // /invoke are unaffected (they rank/serve the FULL table regardless of
  // residency).
  "psketch_begin",
  "psketch_add_entity",
  "psketch_constrain",
  "psketch_solve",
  "psketch_certify",
  "psketch_dof",
  "psketch_op",
  "psketch_extrude",
  "psketch_revolve",
  "psketch_plane_from_face",
];

/**
 * The 3 meta-tools — the fixed-cost funnel to the long tail. Defined in
 * registry.ts (workbench.ts needs it too, and surface.ts imports workbench.ts).
 */
export { META_SURFACE } from "./registry.js";
import { META_SURFACE } from "./registry.js";

/** Core + meta = the minimal-complete default exposure (~18 tools). */
export const MINIMAL_SURFACE = [...CORE_SURFACE, ...META_SURFACE];

/**
 * Register every kernel tool, the two composition tools (workbench, cad_program),
 * and the three meta-tools into one fresh table, and build the session Workbench
 * controller over it. The meta-tools + cad_program close over that same table
 * (find_tool / describe_tool / invoke / cad_program all read and dispatch from
 * it); the Workbench controller owns the bench-switch state machine.
 *
 * `index.ts` calls this to get both the table and the controller (which it then
 * wires to the live server's enable/disable). The test suite and the thin
 * `buildTable()` alias use only the table.
 */
export function buildTableWithControls(served: ServedRegistry | null = loadCheckedInDefs()): {
  table: ToolTable;
  workbench: Workbench;
} {
  const table = new ToolTable();
  registerPerceptionTools(table);
  registerInspectTools(table);
  registerQueryTools(table);
  // The tools that make or change a part, read from the modules that register
  // them (never listed by hand): a call to one puts the working context back
  // on the part (registry.ts, noteWorkingCall).
  const beforeShape = new Set(table.names());
  registerCreateTools(table);
  registerModifyTools(table);
  setShapeTools(table.names().filter((n) => !beforeShape.has(n)));
  registerPsketchTools(table);
  registerIoTools(table);
  registerTimelineTools(table);
  registerBlackboardTools(table);
  registerLabelTools(table);
  registerLensTools(table);
  // The backend-defined tools (the assembly bench): registered generically
  // from their served definitions — no per-tool TypeScript (served.ts).
  // `null` = no definitions could be loaded; index.ts says so at startup.
  if (served !== null) registerServedTools(table, served);
  registerGdtTools(table);
  registerDrawingTools(table);
  // The agent's hands on a sheet: layout verbs (POST /api/drawings/{id}/layout).
  registerDrawingHandsTools(table);
  // The sheet read compactly (layout summary, issues, score, certificate) and
  // as a document (add a view, list, read, delete, rename).
  registerDrawingSheetTools(table);
  // The agent's dimensioning tools: add what the kernel measures (dimension,
  // group, callout), reattach, delete, restore, restyle, count -- each
  // policy-gated (drawing tools slice 2).
  registerDrawingDimensionTools(table);
  registerDrawingEditsTool(table, table);
  // Agent guidance (phase 1): the rulebook's reading of a part or sheet, and
  // a stated decision recorded as the reading of the part.
  registerGuidanceTools(table);
  // The part graph (non-resident): declare, amend, begin and complete a
  // node, query the graph. Approval and waiver are a person's, in the app.
  registerPartGraphTools(table);
  // kb_lookup — FULL table only, by design (policy KB §1.1): never added to
  // CORE_SURFACE / MINIMAL_SURFACE, so the knowledge base costs the resident
  // minimal surface zero tokens; discovery rides find_tool, dispatch invoke.
  registerKbTools(table);
  // The ontology graph (Omnigraph sidecar, through api-server): exact word
  // meanings and issue-kind fixes. Full table only, on the meta bench; reached
  // through invoke in minimal mode like kb_lookup.
  registerOntologyTools(table);
  // Composition tools (S3/S4) — registered into the SAME table so find_tool
  // surfaces them and the token bill counts them.
  const workbench = new Workbench(table, MINIMAL_SURFACE, resolveSurfaceMode());
  registerWorkbenchTool(table, workbench);
  registerCadProgram(table, table);
  // Meta-tools last (they close over the fully-populated table).
  registerMetaTools(table, table);
  return { table, workbench };
}

/**
 * Build only the tool table (the meta-tools + cad_program close over it). The
 * S3/S4 Workbench controller is discarded — used by tests and any caller that
 * needs the static surface without the live bench state machine.
 */
export function buildTable(): ToolTable {
  return buildTableWithControls().table;
}

export type SurfaceMode = "minimal" | "full";

/** ROSHERA_MCP_SURFACE=full restores the full exposure; default is minimal. */
export function resolveSurfaceMode(): SurfaceMode {
  const raw = (process.env.ROSHERA_MCP_SURFACE ?? "minimal").toLowerCase();
  return raw === "full" ? "full" : "minimal";
}

/**
 * The tool names exposed as direct MCP tools for a given mode.
 *  - `full`    restores today's full 90-tool exposure (the transition escape
 *              hatch): every kernel tool directly, meta-tools omitted — with the
 *              whole surface present, the funnel is redundant.
 *  - `minimal` (default) the 15 core verbs + 3 meta-tools; the long tail stays
 *              reachable through invoke at fixed cost.
 */
export function exposedNamesFor(table: ToolTable, mode: SurfaceMode): string[] {
  if (mode === "full") {
    return table.names().filter((n) => !META_SURFACE.includes(n));
  }
  return MINIMAL_SURFACE.filter((n) => table.has(n));
}

/** Summed token-cost proxy over a set of tool names. */
export function billFor(table: ToolTable, names: string[]): number {
  let sum = 0;
  for (const n of names) {
    const e = table.get(n);
    if (e) sum += estimateTokens(e);
  }
  return sum;
}

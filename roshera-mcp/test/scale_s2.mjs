// Slice 2 — MCP scale architecture: meta-tools + minimal default surface.
//
// Node-runnable WITHOUT a live backend. Exercises the gate build in test/.build
// (build first: `npm run test:gates:build` — compiled from src/ on every gate
// run, never the deployable dist/, which is only as fresh as its last manual
// `npm run build`). Four groups, matching the S2 spec:
//   (a) validation parity  — invoke(create_box, bad) === direct-call error;
//                            invoke(create_box, good) produces the identical POST.
//   (b) surface flip       — minimal exposes exactly 31; full exposes 111.
//                            (S3/S4 added 2 core tools: workbench + cad_program;
//                             the "blackboard" commit added blackboard_add_entry;
//                             DFM S7 added 1 analysis tool: dfm_check.)
//   (c) find_tool ranking  — intent queries surface the right tools top-3.
//   (d) hash vector        — TS FNV-1a-64 matches pinned reference vectors.
//
// Run: node test/scale_s2.mjs   (exit 0 = pass, non-zero = fail)

import { McpError, ErrorCode } from "@modelcontextprotocol/sdk/types.js";
import {
  normalizeObjectSchema,
  safeParseAsync,
  getParseErrorMessage,
} from "@modelcontextprotocol/sdk/server/zod-compat.js";

import {
  buildTable,
  MINIMAL_SURFACE,
  CORE_SURFACE,
  META_SURFACE,
  exposedNamesFor,
  billFor,
} from "./.build/surface.js";
import { rankTools } from "./.build/metatools.js";
import { fnv1a64hex, canonicalJson } from "./.build/registry.js";

let failures = 0;
const fail = (m) => {
  console.error("  ✗ " + m);
  failures += 1;
};
const pass = (m) => console.log("  ✓ " + m);
const eq = (a, b) => JSON.stringify(a) === JSON.stringify(b);

// ── (d) FNV-1a-64 hash vectors (pure) ────────────────────────────────────────
console.log("(d) HASH: TS FNV-1a-64 reproduces canonical reference vectors");
{
  // Canonical published FNV-1a-64 test vectors (authoritative). Prove the TS
  // implementation uses the identical algorithm + constants the kernel's
  // fnv1a_64 does (offset 0xcbf29ce484222325, prime 0x100000001b3).
  const VECTORS = [
    ["", "cbf29ce484222325"],
    ["a", "af63dc4c8601ec8c"],
    ["foobar", "85944171f73967e8"],
  ];
  for (const [input, expected] of VECTORS) {
    const got = fnv1a64hex(input);
    if (got === expected) pass(`fnv1a64(${JSON.stringify(input)}) = ${expected}`);
    else fail(`fnv1a64(${JSON.stringify(input)}) = ${got}, expected ${expected}`);
  }

  // canonicalJson sorts keys at every level, compact — byte-compatible with
  // serde_json over a BTreeMap (the form the kernel hashes).
  const canon = canonicalJson({ b: 2, a: 1, c: [3, { y: 2, x: 1 }] });
  if (canon === '{"a":1,"b":2,"c":[3,{"x":1,"y":2}]}')
    pass("canonicalJson sorts keys recursively, compact");
  else fail(`canonicalJson wrong: ${canon}`);

  // The cross-language fixture pinned on BOTH sides (agent_registry.rs test
  // registry_hash_is_over_sorted_keys_and_matches_the_mcp): rows built with
  // keys out of order hash to the same value the kernel serves.
  const xfix = canonicalJson([
    { name: "b_tool", bench: "core", input_schema: { type: "object", properties: { z: { type: "number" }, a: { type: "string" } } } },
    { purpose: "x", name: "a_tool" },
  ]);
  if (fnv1a64hex(xfix) === "b8293979858e86f0")
    pass("cross-language registry fixture hashes to the kernel's pinned value");
  else fail(`cross-language fixture hash ${fnv1a64hex(xfix)} != b8293979858e86f0`);

  // Independent BigInt reference of FNV-1a-64 — the "Rust-computed vector by
  // hand from the algorithm". Cross-checks the production impl on a registry-
  // shaped fixture and pins the value.
  const refFnv = (s) => {
    const MASK = (1n << 64n) - 1n;
    let h = 0xcbf29ce484222325n;
    for (const byte of new TextEncoder().encode(s)) {
      h ^= BigInt(byte);
      h = (h * 0x100000001b3n) & MASK;
    }
    return h.toString(16).padStart(16, "0");
  };
  const fixture = [
    { name: "create_box", bench: "core", token_estimate: 120, stability: "stable" },
  ];
  const canonFixture = canonicalJson(fixture);
  const prod = fnv1a64hex(canonFixture);
  const ref = refFnv(canonFixture);
  const PINNED = "0420e165a6be5c98";
  if (prod === ref && prod === PINNED)
    pass(`registry-shaped fixture hash = ${prod} (production == independent reference == pinned)`);
  else
    fail(`fixture hash mismatch: production=${prod} reference=${ref} pinned=${PINNED}`);
}

// ── (b) Surface flip (pure) ──────────────────────────────────────────────────
console.log("(b) SURFACE: minimal exposes 31, full exposes 111");
const table = buildTable();
{
  // S3/S4 added 2 core composition tools (workbench + cad_program): 90 kernel
  // + 2 composition + 3 meta = 95. DFM S7 added 1 more kernel-analysis tool
  // (dfm_check): 91 + 2 + 3 = 96. The timeline agent-surface slice added 10
  // timeline verbs (history/branch/branches/switch/merge/conflicts/checkpoint
  // /checkpoints/undo/redo): 101 + 2 + 3 = 106. The policy KB slice
  // (2026-07-31) added kb_lookup (FULL table only, never minimal — see
  // test/kb_lookup.mjs for the zero-marginal-cost pin): 102 + 2 + 3 = 107.
  // The closed-question slice (2026-08-02) added ask_choice (the
  // ```roshera:choices``` fence builder; full table + labels bench, never
  // minimal — see test/ask_choice.test.mjs): 103 + 2 + 3 = 108. The sketch
  // slice (2026-08-02) added psketch_plane_from_face, which derives a sketch
  // frame from an existing planar face so a sketch is no longer pinned to a
  // world plane: 104 + 2 + 3 = 109. document_rename (2026-08-09) exposes the
  // long-standing PATCH /api/documents/{id} route (documents.rs) — full
  // table + core bench, never minimal (same non-resident precedent as
  // document_units): 105 + 2 + 3 = 110. recipe_get (2026-08-11, task #10)
  // exposes GET /api/timeline/recipe/{branch_or_document} — a proven build
  // retrieved as a re-parameterizable plan; full table + timeline bench,
  // never minimal (a recipe is consulted per part CLASS, not per operation,
  // so it does not earn resident surface): 106 + 2 + 3 = 111. part_rename
  // (a3ab6b9e, 2026-08-22) exposes POST /api/parts/uuid/{uuid}/name — the
  // only way to name a boolean's RESULT, which otherwise inherits its base's
  // name; full table + core bench, never minimal (measured: the minimal bill
  // did not move at a3ab6b9e): 107 + 2 + 3 = 112. This pin sat stale at 111
  // for a month because no gate ran this file.
  // 112 -> 114 (2026-11-11): drawing_set_dimension + drawing_set_projection
  // (both kernel, "drawing"): 109 + 2 + 3 = 114.
  // 114 -> 115 (2026-11-12): drawing_set_title (kernel, "drawing").
  // 115 -> 116 (2026-11-14): guide_attention (kernel, "core") -- the agent drives
  // the user's app to show them something (POST /api/agent/show).
  // 116 -> 118 (2026-11-15): lens_explain + lens_why_not_sound (kernel,
  // "core") -- the agent reads the Kernel Lens journal.
  // 118 -> 119 (2026-11-17): user_context (kernel, "core") -- the agent reads
  // what the person hovers and has selected (GET /api/agent/user-context).
  // 119 -> 122 (2026-11-18): drawing_dimensions + drawing_dimension_properties
  // + iso286_limits (kernel, "drawing") -- an agent reads and annotates a
  // sheet's dimensions exactly as a person does in the drawing tab.
  // 122 -> 127 (2026-11-20): gdt_fcf_update + gdt_fcf_delete + gdt_datum_update
  // + gdt_datum_delete + gdt_dimensional_delete (kernel, "drawing") -- the agent
  // corrects GD&T it authored in place instead of undoing the timeline.
  // 127 -> 128 (2026-11-20): drawing_spaces (kernel, "drawing") -- the agent
  // sees a sheet as its scored spaces.
  // 128 -> 129 (2026-11-20): drawing_look (kernel, "drawing") -- the agent
  // sees a sheet, or one space of it, as an image.
  // 129 -> 135 (2026-11-20): the agent's hands on a sheet -- six layout verbs
  // (kernel, "drawing"; POST /api/drawings/{id}/layout).
  // 135 -> 136 (2026-11-23): sim_static (kernel, "analysis") -- a linear
  // static study: set-up checks, mesh, solve, verdict.
  // 136 -> 139 (2026-11-23): sim_mesh, sim_setup, sim_session -- the study
  // walked through with the person, stage by stage.
  // 139 -> 140 (2026-11-23): sim_materials -- the cited material library.
  // 140 -> 141 (2026-11-24): timeline_dependencies.
  // 141 -> 142 (2026-11-24): timeline_material_change.
  // 142 -> 143 (2026-11-26): drawing_set_sheet.
  // 143 -> 145 (2026-11-30): ontology_resolve + ontology_issue_fix (kernel-served,
  // "meta" bench -- lookups in the ontology graph, not funnel tools).
  // 145 -> 154 (2026-12-03, drawing tools slice 1): drawing_layout_summary,
  // drawing_issues, drawing_score, drawing_certificate, drawing_add_view,
  // drawing_list, drawing_get, drawing_delete, drawing_rename.
  // 154 -> 162 (2026-12-03, drawing tools slice 2): drawing_add_dimension
  // (callouts too), drawing_add_dimension_group, drawing_reattach_dimension,
  // drawing_delete_added_dimension, drawing_restore_dimension,
  // drawing_suppressed_dimensions, drawing_restyle_dimensions,
  // drawing_count_dimensions.
  // 162 -> 165 (2026-12-04, agent guidance phase 1): guidance_status,
  // guidance_review, guidance_decide.
  // 165 -> 170 (2026-12-08, part graph): part_target_declare,
  // part_target_amend, part_node_begin, part_node_complete, part_graph.
  // 170 -> 171 (2026-12-27): gdt_thread -- which holes are tapped.
  // 171 -> 172 (2026-12-28): drawing_notes -- the sheet's written notes.
  // 172 -> 173 (2026-12-28): drawing_edits -- several sheet edits as one.
  // 173 -> 174 (2026-12-28): drawing_scheme -- what a sheet is measured from.
  // 174 -> 176 (2026-12-30): extrude_face, psketch_edit.
  // 176 -> 177 (2026-12-30): height_field.
  // 177 -> 179 (2026-12-31): scaled_loft, path_sweep.
  if (table.size === 179) pass("table holds 179 tools (174 kernel + 2 composition + 3 meta)");
  else fail(`table size ${table.size}, expected 179`);

  // NOTE: this block's pinned counts (core=18, minimal=21) reflect a PRE-
  // EXISTING drift discovered while rebuilding dist/ for DFM S7, not a count
  // dfm_check touches (dfm_check is not in CORE_SURFACE/MINIMAL_SURFACE): the
  // 88e458c9 "blackboard" commit added `blackboard_add_entry` to CORE_SURFACE
  // without updating this test's pinned "17"s. Corrected to match reality.
  // Pin moved 18/21 -> 28/31 (2026-08-10, task #12, decided): the whole
  // psketch_* family (10 tools: begin/add_entity/constrain/solve/certify/dof/
  // op/extrude/revolve/plane_from_face) joined CORE_SURFACE — see surface.ts's
  // comment on the addition for why.
  const minimal = exposedNamesFor(table, "minimal");
  if (minimal.length === 31) pass("minimal surface exposes exactly 31 tools");
  else fail(`minimal surface exposes ${minimal.length}, expected 31`);

  const minimalSet = new Set(minimal);
  const expectedSet = new Set(MINIMAL_SURFACE);
  if (minimal.length === expectedSet.size && [...expectedSet].every((n) => minimalSet.has(n)))
    pass("minimal surface = the 28 core + 3 meta names exactly");
  else fail(`minimal surface names differ: ${minimal.join(",")}`);

  if (CORE_SURFACE.length === 28) pass("core list is 28 tools (16 verbs + workbench + cad_program + 10 psketch_*)");
  else fail(`core list is ${CORE_SURFACE.length}, expected 28`);
  if (META_SURFACE.length === 3) pass("meta list is 3 tools");
  else fail(`meta list is ${META_SURFACE.length}, expected 3`);

  const full = exposedNamesFor(table, "full");
  // 109 -> 111 (2026-11-11): drawing_set_dimension + drawing_set_projection.
  // 113 -> 115 (2026-11-15): lens_explain + lens_why_not_sound.
  // 115 -> 116 (2026-11-17): user_context.
  // 116 -> 119 (2026-11-18): drawing_dimensions + drawing_dimension_properties
  // + iso286_limits.
  // 119 -> 124 (2026-11-20): the five GD&T edit / delete tools.
  // 124 -> 125 (2026-11-20): drawing_spaces.
  // 125 -> 126 (2026-11-20): drawing_look.
  // 126 -> 132 (2026-11-20): the six layout verbs (agent hands).
  // 132 -> 133 (2026-11-23): sim_static.
  // 133 -> 136 (2026-11-23): sim_mesh, sim_setup, sim_session.
  // 136 -> 137 (2026-11-23): sim_materials.
  // 137 -> 138 (2026-11-24): timeline_dependencies.
  // 138 -> 139 (2026-11-24): timeline_material_change.
  // 139 -> 140 (2026-11-26): drawing_set_sheet.
  // 140 -> 142 (2026-11-30): ontology_resolve + ontology_issue_fix.
  // 142 -> 151 (2026-12-03): the nine drawing tools of slice 1.
  // 151 -> 159 (2026-12-03): the eight dimensioning tools of slice 2.
  // 159 -> 162 (2026-12-04): guidance_status, guidance_review, guidance_decide.
  // 162 -> 167 (2026-12-08): the five part-graph tools.
  // 167 -> 168 (2026-12-27): gdt_thread.
  // 168 -> 169 (2026-12-28): drawing_scheme.
  // 169 -> 171 (2026-12-28, counted 12-30): drawing_notes, drawing_edits.
  // 171 -> 173 (2026-12-30): extrude_face, psketch_edit.
  // 173 -> 174 (2026-12-30): height_field.
  // 174 -> 176 (2026-12-31): scaled_loft, path_sweep.
  if (full.length === 176) pass("full surface exposes exactly 176 tools (meta excluded)");
  else fail(`full surface exposes ${full.length}, expected 176`);
  if (!full.some((n) => META_SURFACE.includes(n)))
    pass("full surface omits the meta-tools (they are the minimal-surface mechanism)");
  else fail("full surface unexpectedly includes meta-tools");

  // The MEASURE — bills. Minimal target <8k tokens; full is the worst-client bill.
  //
  // Target moved 5000 -> 8000 (2026-08-10, task #12). Split the provenance:
  // Varun decided (task #12) to make psketch_* resident and to ACCEPT its
  // token cost — he did not pick "8000". Making the family resident
  // (surface.ts) measures minimal at 7797 — +2819 over the prior 4978 pin
  // (test/kb_lookup.mjs's own minimalBill pin, same table). The 2819 is the
  // family's real schema weight (psketch_add_entity/extrude/op/constrain/
  // revolve carry union-typed entity/constraint/op documentation IN the
  // description, same wire-contract-heavy shape the budget gate
  // (tools/mcp_budget_gate.py) already allowlists for revolve/assembly_mate/
  // drill_pattern) — not fat: no redundant wording was found to trim without
  // deleting the per-kind param docs an agent needs to call these tools
  // correctly on the first try. The specific new ceiling (8000) is THIS
  // re-pin's own derivation, not a Varun-picked number: it matches the
  // CI-authoritative BILL_BUDGET already in mcp_budget_gate.py, so 7797 is
  // measured to comfortably clear the gate that actually ships, and this test
  // is raised to match that number rather than invent a second, disagreeing
  // ceiling.
  // Measured 2026-09-24: 7970 — +58 timeline_checkpoint (e0548c88, the
  // verification-scope gate's wording) and +115 blackboard_add_entry
  // (a29d241c, the KaTeX notation the Blackboard renders). 30 tokens of
  // headroom remain under 8000; the next resident-description growth must
  // pay for itself or re-open the budget decision.
  // 2026-11-07: 7973 — +3 psketch_solve (SK-C4: its description states what
  // Converged means and that violations/dof/certificate come back). 27 left.
  // 2026-11-18: 7998 — +14 clear_parts (`confirm`) and +11 psketch_revolve
  // (`angle_deg`); both new parameter texts were cut to the bone to fit.
  // 2 left: the next resident growth re-opens the budget decision.
  // 2026-12-06: 7997 -- kernel round 2 gave psketch_op fillet/chamfer/slot/
  // rounded_rectangle and psketch_add_entity the faceted_arc refusal (+153);
  // paid for by cutting add_entity's bulk-path prose, so the target stands.
  // 2026-12-21: 7984 -- Blackboard round B1: blackboard_add_entry gained the
  // `step` row argument, paid for by cutting its description (-13 net).
  const minimalBill = billFor(table, MINIMAL_SURFACE);
  const fullBill = billFor(table, table.names());
  console.log(`      token bill: minimal=${minimalBill}, full=${fullBill}`);
  if (minimalBill < 8000) pass(`minimal token bill ${minimalBill} < 8000 target`);
  else fail(`minimal token bill ${minimalBill} exceeds the 8000 target`);
  if (fullBill > minimalBill) pass(`full bill ${fullBill} > minimal ${minimalBill} (the flip pays off)`);
  else fail("full bill is not greater than minimal — measurement broken");
}

// ── (c) find_tool ranking (pure) ─────────────────────────────────────────────
console.log("(c) FIND_TOOL: intent queries surface the right tools top-3");
{
  const top3 = (q) => rankTools(table, q, undefined, 5).slice(0, 3).map((r) => r.name);

  const drill = top3("drill a bolt circle");
  if (drill.includes("drill_pattern")) pass(`'drill a bolt circle' top-3 = [${drill}] includes drill_pattern`);
  else fail(`'drill a bolt circle' top-3 = [${drill}] missing drill_pattern`);

  const shot = top3("screenshot the scene");
  const hasScene = shot.includes("scene_view");
  const hasRender = shot.includes("render_part");
  if (hasScene && hasRender) pass(`'screenshot the scene' top-3 = [${shot}] includes scene_view + render_part`);
  else fail(`'screenshot the scene' top-3 = [${shot}] missing scene_view/render_part`);

  // Timeline agent surface: the branch/merge verbs must be discoverable by
  // intent — the whole slice rides find_tool, not the minimal surface.
  const forkQ = top3("fork a branch to explore in parallel");
  if (forkQ.includes("timeline_branch"))
    pass(`'fork a branch to explore in parallel' top-3 = [${forkQ}] includes timeline_branch`);
  else fail(`'fork a branch to explore in parallel' top-3 = [${forkQ}] missing timeline_branch`);

  const mergeQ = top3("merge my branch back with conflict witnesses");
  if (mergeQ.includes("timeline_merge") || mergeQ.includes("timeline_conflicts"))
    pass(`'merge my branch back…' top-3 = [${mergeQ}] includes timeline_merge/conflicts`);
  else fail(`'merge my branch back…' top-3 = [${mergeQ}] missing timeline_merge/timeline_conflicts`);

  // Zero-hit honesty: an unmatchable query returns empty, and find_tool says so.
  const none = rankTools(table, "zzqxwv nonsense gibberish", undefined, 5);
  if (none.length === 0) pass("unmatchable query ranks to empty (honest zero-hit)");
  else fail(`unmatchable query returned ${none.length} results: ${none.map((r) => r.name)}`);

  // A bare number is a value, not an intent: a query of dimensions alone must
  // match nothing. Before metatools.ts dropped digit-only tokens, "20" landed
  // on blackboard_add_entry's worked example ("48\cos 20^\circ") with a rare
  // word's IDF and outranked create_cone for "tapered spigot 20 at the base…".
  const numbersOnly = rankTools(table, "20 12 200", undefined, 5);
  if (numbersOnly.length === 0) pass("a query of bare numbers ranks to empty (values are not intents)");
  else fail(`bare-number query '20 12 200' matched ${numbersOnly.map((r) => r.name)} — digits are ranking as intent`);

  // …but a STANDARD's number is an intent: "ISO 2768" names the general-
  // tolerance table kb_lookup serves. Dropping bare digits must not strip the
  // number off its standard (it did: make_drawing ranked #1 on "iso" alone).
  const isoTop = rankTools(table, "ISO 2768", undefined, 5).map((r) => r.name);
  if (isoTop[0] === "kb_lookup") pass(`'ISO 2768' ranks kb_lookup #1 (a standard's number is kept) [${isoTop}]`);
  else fail(`'ISO 2768' top-5 = [${isoTop}] — kb_lookup must be #1; the standard's number was lost`);

  const findTool = table.get("find_tool");
  const emptyRes = await findTool.handler({ query: "zzqxwv nonsense gibberish" });
  const emptyText = emptyRes.content[0].text;
  if (emptyText.includes("Broaden") || emptyText.includes("broaden"))
    pass("find_tool zero-hit result suggests broadening the query");
  else fail(`find_tool zero-hit missing broaden suggestion: ${emptyText}`);
}

// ── (a) Validation parity + dispatch parity (mock the api()/fetch layer) ─────
console.log("(a) INVOKE: validation parity + identical POST body vs direct call");
{
  const entry = table.get("create_box");
  const invoke = table.get("invoke");

  // -- validation parity: bad args produce the identical typed error --
  // `.strict()` on create_box rejects the unknown key `bogus`.
  const badArgs = { width: 10, depth: 10, height: 5, bogus: 1 };

  // Independent "direct call" oracle: exactly what the SDK's validateToolInput
  // does — same normalize + parse + message template + McpError wrapping.
  async function directCallError(schema, args, name) {
    const obj = normalizeObjectSchema(schema);
    const parsed = await safeParseAsync(obj ?? schema, args);
    if (parsed.success) return null;
    const err = "error" in parsed ? parsed.error : "Unknown error";
    const msg = getParseErrorMessage(err);
    return new McpError(
      ErrorCode.InvalidParams,
      `Input validation error: Invalid arguments for tool ${name}: ${msg}`,
    );
  }

  const oracleErr = await directCallError(entry.schema, badArgs, "create_box");
  let invokeErr = null;
  try {
    await invoke.handler({ name: "create_box", args: badArgs });
  } catch (e) {
    invokeErr = e;
  }
  if (!oracleErr) {
    fail("oracle expected create_box bad args to fail validation, but it passed");
  } else if (!invokeErr) {
    fail("invoke did NOT reject bad create_box args (validation parity broken)");
  } else if (invokeErr instanceof McpError && invokeErr.code === oracleErr.code && invokeErr.message === oracleErr.message) {
    pass("invoke bad-args error deep-equals the direct-call typed error (code + message)");
  } else {
    fail(`invoke error ≠ direct error:\n    invoke: ${invokeErr.code} ${invokeErr.message}\n    direct: ${oracleErr.code} ${oracleErr.message}`);
  }

  // -- dispatch parity: good args → identical POST body via invoke vs direct --
  process.env.ROSHERA_MCP_AUTOVERIFY = "0"; // skip ambient perception fetches
  const captured = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init = {}) => {
    const method = init.method ?? "GET";
    const u = String(url);
    let body = null;
    if (init.body) {
      try { body = JSON.parse(init.body); } catch { body = init.body; }
    }
    captured.push({ method, url: u, body });
    // Canned responses for the create_box call chain.
    let payload = null;
    if (method === "POST" && u.includes("/api/geometry/box")) payload = { object: { id: "uuid-box-1" } };
    else if (method === "GET" && u.endsWith("/api/agent/parts")) payload = [{ id: 1 }];
    else if (method === "GET" && u.includes("/api/agent/parts/")) payload = { location: { center_world: [0, 0, 2.5], dimensions_world: [10, 20, 5] } };
    else payload = {};
    const text = JSON.stringify(payload);
    return { ok: true, status: 200, text: async () => text };
  };

  const goodArgs = { width: 10, depth: 20, height: 5 };
  const boxBodyOf = () => {
    const rec = captured.find((c) => c.method === "POST" && c.url.includes("/api/geometry/box"));
    return rec ? rec.body : null;
  };

  try {
    // The intent gate (gates.ts, 2026-08-01) refuses solid-mutating calls
    // until a named intent checkpoint is open. Open one through the REAL
    // checkpoint path — the canned fetch answers its POSTs with {}.
    await table.get("timeline_checkpoint").handler({
      name: "S2 parity fixture: 10x20x5 box via direct + invoke",
      branch: "main",
    });
    // Direct call: SDK parses args through the schema, then calls the handler.
    const obj = normalizeObjectSchema(entry.schema);
    const parsedDirect = (await safeParseAsync(obj ?? entry.schema, goodArgs)).data;
    captured.length = 0;
    const directRes = await entry.handler(parsedDirect);
    const directBody = boxBodyOf();

    // Invoke: parses internally through the SAME schema, then dispatches.
    captured.length = 0;
    const invokeRes = await invoke.handler({ name: "create_box", args: goodArgs });
    const invokeBody = boxBodyOf();

    if (directBody && invokeBody && eq(directBody, invokeBody))
      pass(`invoke POST body === direct POST body: ${JSON.stringify(invokeBody)}`);
    else
      fail(`POST body differs:\n    direct: ${JSON.stringify(directBody)}\n    invoke: ${JSON.stringify(invokeBody)}`);

    // Defaults must be applied by invoke (plane→xy ⇒ u_axis=[1,0,0], base at origin).
    if (invokeBody && eq(invokeBody.u_axis, [1, 0, 0]) && eq(invokeBody.center, [0, 0, 0]))
      pass("invoke applied schema defaults before dispatch (plane=xy, base at origin)");
    else
      fail(`invoke did not apply defaults: ${JSON.stringify(invokeBody)}`);

    // Identical tool result too (same handler, same canned backend).
    if (eq(directRes, invokeRes)) pass("invoke result === direct result (same handler dispatched)");
    else fail("invoke result differs from direct result");
  } finally {
    globalThis.fetch = realFetch;
    delete process.env.ROSHERA_MCP_AUTOVERIFY;
  }

  // -- honesty: invoke on an unknown name → typed error naming nearest matches --
  const unknownRes = await invoke.handler({ name: "dril", args: {} });
  const unknownText = unknownRes?.content?.[0]?.text ?? "";
  if (unknownRes?.isError && unknownText.includes("drill_pattern"))
    pass("invoke(unknown) returns a typed error naming the nearest match (drill_pattern)");
  else fail(`invoke(unknown) should name nearest matches: ${unknownText}`);
}

console.log(failures === 0 ? "\nPASS — S2 scale invariants hold" : `\nFAIL — ${failures} problem(s)`);
process.exit(failures === 0 ? 0 : 1);

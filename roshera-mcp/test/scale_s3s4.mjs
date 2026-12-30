// Slices 3 + 4 — MCP scale architecture: workbenches + cad_program.
//
// Node-runnable WITHOUT a live backend (mocks the fetch layer). Exercises the
// compiled dist/ directly (build first: `npm run build`).
//
//   S3 WORKBENCH
//     (w1) status shape        — {active_bench, exposed_count, token_bill, benches};
//                                 pinned per-bench tool counts (surface drift)
//     (w1b) timeline switchable— 'timeline' (2026-07-31) is a real bench, not just
//                                 a classification: SWITCHABLE_BENCHES, pre-mount,
//                                 enter()/exit() all cover it
//     (w2) switch changes set  — entering a bench exposes it, retires the previous
//     (w3) ≤36 in every bench  — live surface ceiling holds for all 6 + core_only
//     (w4) transition mechanics— apply(enable,disable) fires the right tool sets
//     (w5) invoke reaches      — a bench tool invokes while its bench is INACTIVE
//   S4 cad_program
//     (a) up-front validation  — 5 ops, invalid 3rd → typed report, ZERO executed
//     (b) stop-on-first-error  — 5 ops, 3rd fails → ledger [ok,ok,err], completed=2
//     (c) certificates present — ok ops carry the op's own soundness verdict
//     (d) recursion+destructive guards — meta ops + clear/delete refused at validation
//
// Run: node test/scale_s3s4.mjs   (exit 0 = pass, non-zero = fail)

import {
  buildTableWithControls,
  MINIMAL_SURFACE,
} from "./.build/surface.js";
import {
  Workbench,
  SWITCHABLE_BENCHES,
  LIVE_SURFACE_CEILING,
} from "./.build/workbench.js";

let failures = 0;
const fail = (m) => {
  console.error("  ✗ " + m);
  failures += 1;
};
const pass = (m) => console.log("  ✓ " + m);
const setEq = (a, b) => {
  const A = new Set(a), B = new Set(b);
  return A.size === B.size && [...A].every((x) => B.has(x));
};
/** Parse the first text content block of a tool result as JSON. */
const jsonOf = (res) => {
  const t = (res?.content ?? []).find((c) => c.type === "text");
  return t ? JSON.parse(t.text) : null;
};

// ─────────────────────────────────────────────────────────────────────────────
// S3 — WORKBENCHES
// ─────────────────────────────────────────────────────────────────────────────
console.log("(w1) WORKBENCH status shape");
{
  const { table, workbench } = buildTableWithControls();
  const res = await table.get("workbench").handler({ mode: "status" });
  const st = jsonOf(res);
  const hasKeys =
    st &&
    typeof st.active_bench === "string" &&
    typeof st.exposed_count === "number" &&
    typeof st.token_bill === "number" &&
    st.benches &&
    typeof st.benches === "object";
  if (hasKeys) pass(`status = {active_bench:${st.active_bench}, exposed_count:${st.exposed_count}, token_bill:${st.token_bill}, benches:{…}}`);
  else fail(`status shape wrong: ${JSON.stringify(st)}`);

  if (st.active_bench === "core_only") pass("fresh session reports active_bench=core_only");
  else fail(`fresh session active_bench=${st.active_bench}, expected core_only`);

  // benches map carries a count for every switchable bench.
  const missing = SWITCHABLE_BENCHES.filter((b) => typeof st.benches[b] !== "number");
  if (missing.length === 0) pass(`benches map counts all ${SWITCHABLE_BENCHES.length} benches: ${SWITCHABLE_BENCHES.map((b) => `${b}:${st.benches[b]}`).join(" ")}`);
  else fail(`benches map missing counts for: ${missing.join(", ")}`);

  // Exact per-bench tool-count pins — a tool added/removed/reclassified must
  // fail loudly here, not just leave "some number present". `timeline`
  // (2026-07-31 bench-hygiene pass) carries all 15 history/branching/
  // certification tools: the 12 timeline_* verbs + rebuild_certificate +
  // clear_timeline + bind_parameter_name.
  // 2026-08-02 repin, all three earned:
  //   sketch 14→15   psketch_plane_from_face. It had fallen through to the
  //                  `meta` fallback, so sketch-on-face was unreachable from
  //                  the sketch bench — this pin is what surfaced it.
  //   analysis 13→14 kb_lookup (policy-KB slice, 07-31).
  //   labels   10→11 ask_choice (closed-question slice, 08-02).
  const EXPECTED_BENCH_COUNTS = {
    sketch: 16, // 15 -> 16 (2026-12-30): psketch_edit
    assembly: 12,
    // 8 -> 19 (2026-11-20). This pin sat stale at 8 while the bench grew to
    // 14 (drawing_set_dimension / _projection / _title, drawing_dimensions,
    // drawing_dimension_properties, iso286_limits); +5 = the GD&T correction
    // verbs (gdt_fcf_update / _delete, gdt_datum_update / _delete,
    // gdt_dimensional_delete).
    // 19 -> 20 (2026-11-20): drawing_spaces.
    // 20 -> 21 (2026-11-20): drawing_look.
    // 21 -> 27 (2026-11-24 repin): the six layout verbs (drawing_move_dimension,
    // drawing_align, drawing_move_view, drawing_reattach_leader,
    // drawing_remove_view, drawing_remove_dimension) landed 2026-11-20 with the
    // ceiling raised to 58 but this pin left at 21 -- this file was in no npm
    // script; it now runs in test:gates.
    // 27 -> 28 (2026-11-26): drawing_set_sheet (ceiling 58 -> 59).
    // 28 -> 37 (2026-12-03, drawing tools slice 1): drawing_layout_summary,
    // drawing_issues, drawing_score, drawing_certificate, drawing_add_view,
    // drawing_list, drawing_get, drawing_delete, drawing_rename (ceiling 59 -> 68).
    // 37 -> 45 (2026-12-03, drawing tools slice 2): the eight dimensioning
    // tools (ceiling 68 -> 76).
    // 45 -> 48 (2026-12-04, agent guidance phase 1): guidance_status,
    // guidance_review, guidance_decide (ceiling 76 -> 79).
    // 48 -> 49 (2026-12-27): gdt_thread, which holes are tapped (ceiling 79 -> 80).
    // 49 -> 50 (2026-12-28): drawing_notes, the written notes (ceiling 80 -> 81).
    // 50 -> 51 (2026-12-28): drawing_edits, several edits as one (ceiling 81 -> 82).
    // 51 -> 52 (2026-12-28): drawing_scheme (ceiling 82 -> 83).
    drawing: 52,
    // 14 -> 19 (sim_* landed 2026-11-23) -> 14 (2026-11-24): the five sim_*
    // tools moved to their own 'simulate' bench.
    analysis: 14,
    simulate: 5,
    labels: 11,
    // 15 -> 16 (2026-08-11, task #10): `recipe_get` — retrieval of a
    // certified past build as a re-parameterizable plan. History/
    // certification concern, same bench as the rest of the family.
    // 16 -> 17 (2026-11-24): timeline_dependencies.
    // 17 -> 18 (2026-11-24): timeline_material_change.
    timeline: 18,
  };
  for (const [bench, expected] of Object.entries(EXPECTED_BENCH_COUNTS)) {
    const got = st.benches[bench];
    if (got === expected) pass(`bench '${bench}' pinned count: ${got}`);
    else fail(`bench '${bench}' count ${got}, expected pinned ${expected}`);
  }

  if (st.exposed_count === MINIMAL_SURFACE.length)
    pass(`core_only exposed_count = ${st.exposed_count} = MINIMAL_SURFACE (${MINIMAL_SURFACE.length})`);
  else fail(`core_only exposed_count ${st.exposed_count} ≠ MINIMAL_SURFACE ${MINIMAL_SURFACE.length}`);
}

console.log("(w1b) WORKBENCH: 'timeline' is switchable (history/branching/certification bench)");
{
  const { workbench } = buildTableWithControls();

  if (SWITCHABLE_BENCHES.includes("timeline"))
    pass("SWITCHABLE_BENCHES includes 'timeline'");
  else fail(`SWITCHABLE_BENCHES missing 'timeline': ${SWITCHABLE_BENCHES.join(",")}`);

  const timelineTools = workbench.benchToolNames("timeline");
  if (timelineTools.length === 18)
    pass(`timeline bench holds exactly 16 tools: ${timelineTools.join(",")}`);
  else fail(`timeline bench holds ${timelineTools.length} tools, expected 18: ${timelineTools.join(",")}`);

  // index.ts pre-mounts every switchable-bench tool (disabled) at startup so a
  // later enable() has a real handle to flip — a tool missing from this set
  // would report switched=true while nothing actually becomes live.
  const preMounted = new Set(workbench.allSwitchableBenchTools());
  const allPreMounted = timelineTools.every((n) => preMounted.has(n));
  if (allPreMounted) pass("all 18 timeline tools are in allSwitchableBenchTools() (pre-mount set)");
  else fail(`timeline tools missing from allSwitchableBenchTools(): ${timelineTools.filter((n) => !preMounted.has(n)).join(",")}`);

  const r = workbench.enter("timeline");
  const exposed = new Set(workbench.exposedNames());
  const timelineExposed = timelineTools.every((n) => exposed.has(n));
  const coreStill = MINIMAL_SURFACE.every((n) => exposed.has(n));
  if (timelineExposed && coreStill && r.switched)
    pass(`enter('timeline') exposes ${timelineTools.length} timeline tools on top of core+meta (switched=true)`);
  else fail(`enter('timeline') did not expose timeline tools on top of core: switched=${r.switched}`);

  // Pin moved MINIMAL_SURFACE+15 -> MINIMAL_SURFACE+14 (2026-08-10, task #12):
  // exposedNames() is now deduped (workbench.ts) so a core∩bench member is
  // never counted twice. timeline_checkpoint is BOTH core-resident (surface.ts
  // CORE_SURFACE) and bench:'timeline', so entering 'timeline' adds only its
  // OTHER 14 tools on top of core — the +15 formula here used to pass by
  // accident (the un-deduped double-count of timeline_checkpoint cancelled
  // the arithmetic); it is now the honest count.
  // +14 -> +15 (2026-08-11, task #10): recipe_get is the 16th timeline tool
  // and is NOT core-resident, so it adds one to the on-top-of-core count.
  if (r.exposed_count === MINIMAL_SURFACE.length + 17)
    pass(`timeline exposed_count = ${r.exposed_count} = MINIMAL_SURFACE(${MINIMAL_SURFACE.length}) + 17 (18 timeline tools, 1 already core-resident)`);
  else fail(`timeline exposed_count ${r.exposed_count} ≠ ${MINIMAL_SURFACE.length + 17}`);

  const back = workbench.enter("core_only");
  const afterCore = new Set(workbench.exposedNames());
  if (setEq([...afterCore], MINIMAL_SURFACE) && back.active_bench === "core_only")
    pass("core_only retires the timeline bench back to exactly core+meta");
  else fail(`core_only did not retire timeline: ${[...afterCore].length} tools`);
}

console.log("(w2) WORKBENCH switch changes the exposed set");
{
  const { workbench } = buildTableWithControls();
  const base = new Set(workbench.exposedNames());

  const sketchRes = workbench.enter("sketch");
  const afterSketch = new Set(workbench.exposedNames());
  const sketchTools = workbench.benchToolNames("sketch");
  const sketchExposed = sketchTools.every((n) => afterSketch.has(n));
  const coreStill = MINIMAL_SURFACE.every((n) => afterSketch.has(n));
  if (sketchExposed && coreStill && sketchRes.switched)
    pass(`enter('sketch') exposes ${sketchTools.length} sketch tools on top of core+meta (switched=true)`);
  else fail(`enter('sketch') did not expose sketch tools on top of core: switched=${sketchRes.switched}`);

  const asmRes = workbench.enter("assembly");
  const afterAsm = new Set(workbench.exposedNames());
  // 2026-08-10 (task #12) split this into two invariants: a bench switch
  // retires only the NON-resident sketch tools (5: create_sketch,
  // sketch_add_shape, sketch_points, sketch_extrude, plane_from_face) — the
  // other 10 (the whole psketch_* family) are ALSO core-resident
  // (CORE_SURFACE, surface.ts) and must survive every bench switch, exactly
  // like blackboard_add_entry/timeline_checkpoint already do. The old single
  // "every sketch tool is gone" assertion is now FALSE BY DESIGN for those 10.
  const nonResidentSketch = sketchTools.filter((n) => !MINIMAL_SURFACE.includes(n));
  const sketchRetired = nonResidentSketch.every((n) => !afterAsm.has(n));
  const residentSketch = sketchTools.filter((n) => MINIMAL_SURFACE.includes(n));
  const residentsSurvive = residentSketch.every((n) => afterAsm.has(n));
  const asmTools = workbench.benchToolNames("assembly");
  const asmExposed = asmTools.every((n) => afterAsm.has(n));
  if (sketchRetired && residentsSurvive && asmExposed)
    pass(
      `switching to 'assembly' retires the ${nonResidentSketch.length} non-resident sketch tools, ` +
        `keeps the ${residentSketch.length} core-resident psketch_* ones live, and exposes assembly tools`,
    );
  else
    fail(
      `switch to assembly wrong (sketchRetired=${sketchRetired}, residentsSurvive=${residentsSurvive}, asmExposed=${asmExposed})`,
    );

  const coreOnlyRes = workbench.enter("core_only");
  const afterCore = new Set(workbench.exposedNames());
  if (setEq([...afterCore], MINIMAL_SURFACE) && coreOnlyRes.active_bench === "core_only")
    pass("core_only retires the active bench back to exactly core+meta");
  else fail(`core_only did not return to minimal surface: ${[...afterCore].length} tools`);

  // Honesty caveat must be present on a real switch (spec §3.5).
  if (sketchRes.notice.includes("list_changed") && sketchRes.notice.toLowerCase().includes("invoke"))
    pass("switch notice carries the client-capability caveat + invoke-reaches-everything");
  else fail(`switch notice missing honesty caveat: ${sketchRes.notice}`);
}

console.log("(w3) WORKBENCH ≤36 live-surface ceiling in every bench");
{
  const { workbench } = buildTableWithControls();
  for (const bench of [...SWITCHABLE_BENCHES, "core_only"]) {
    const r = workbench.enter(bench);
    const n = r.exposed_count;
    if (n <= LIVE_SURFACE_CEILING && n >= MINIMAL_SURFACE.length)
      pass(`bench '${bench}': ${n} tools live (≤ ${LIVE_SURFACE_CEILING})`);
    else fail(`bench '${bench}': ${n} tools live — violates [${MINIMAL_SURFACE.length}, ${LIVE_SURFACE_CEILING}]`);
  }
}

console.log("(w4) WORKBENCH transition mechanics (apply enable/disable sets)");
{
  const { workbench } = buildTableWithControls();
  const calls = [];
  workbench.setApply((toEnable, toDisable) => calls.push({ toEnable, toDisable }));

  workbench.enter("drawing");
  const drawingTools = workbench.benchToolNames("drawing");
  if (calls.length === 1 && setEq(calls[0].toEnable, drawingTools) && calls[0].toDisable.length === 0)
    pass(`enter('drawing') → apply enables exactly the ${drawingTools.length} drawing tools, disables none`);
  else fail(`enter('drawing') apply wrong: ${JSON.stringify(calls[0])}`);

  workbench.enter("labels");
  const labelTools = workbench.benchToolNames("labels");
  const t = calls[1];
  if (t && setEq(t.toEnable, labelTools) && setEq(t.toDisable, drawingTools))
    pass("switch drawing→labels → apply enables label tools AND disables drawing tools");
  else fail(`drawing→labels apply wrong: ${JSON.stringify(t)}`);
}

console.log("(w5) WORKBENCH: invoke reaches a bench tool while its bench is INACTIVE");
{
  const { table, workbench } = buildTableWithControls();
  // Make 'sketch' active so the 'labels' bench is inactive (label_list NOT exposed).
  workbench.enter("sketch");
  const exposed = new Set(workbench.exposedNames());
  const labelsInactive = !exposed.has("label_list");

  const realFetch = globalThis.fetch;
  let called = 0;
  globalThis.fetch = async (url, init = {}) => {
    called += 1;
    const payload = String(url).includes("/labels")
      ? [{ name: "throat", kind: "face" }]
      : {};
    return { ok: true, status: 200, text: async () => JSON.stringify(payload) };
  };
  try {
    const res = await table.get("invoke").handler({ name: "label_list", args: { part_id: 1 } });
    const text = (res?.content ?? []).map((c) => c.text ?? "").join("");
    if (labelsInactive && !res.isError && text.includes("throat") && called > 0)
      pass("invoke('label_list') dispatched and returned data while the labels bench was INACTIVE (capability never gated)");
    else fail(`invoke did not reach inactive-bench tool: inactive=${labelsInactive} isError=${res.isError} called=${called} text=${text.slice(0, 80)}`);
  } finally {
    globalThis.fetch = realFetch;
  }
}

console.log("(w6) WORKBENCH: full surface mode → switching is a no-op with an honest notice");
{
  const prev = process.env.ROSHERA_MCP_SURFACE;
  process.env.ROSHERA_MCP_SURFACE = "full";
  try {
    const { workbench } = buildTableWithControls();
    const before = new Set(workbench.exposedNames());
    const r = workbench.enter("sketch");
    const after = new Set(workbench.exposedNames());
    if (!r.switched && setEq([...before], [...after]) && r.active_bench === "full")
      pass("full mode: workbench('sketch') did not change exposure (switched=false, active_bench=full)");
    else fail(`full mode switch was not a no-op: switched=${r.switched} active=${r.active_bench}`);
    if (r.notice.toLowerCase().includes("full") && r.notice.toLowerCase().includes("no-op"))
      pass("full mode notice honestly states the no-op");
    else fail(`full mode notice unclear: ${r.notice}`);
  } finally {
    if (prev === undefined) delete process.env.ROSHERA_MCP_SURFACE;
    else process.env.ROSHERA_MCP_SURFACE = prev;
  }
}

// ─────────────────────────────────────────────────────────────────────────────
// S4 — cad_program
// ─────────────────────────────────────────────────────────────────────────────

// A create_box-shaped mock backend. `failBoxAt` (1-based) makes the Nth box POST
// return 400. Records every box POST so we can assert ops after a stop never ran.
function installBoxMock({ failBoxAt = 0 } = {}) {
  const real = globalThis.fetch;
  const state = { boxPosts: 0 };
  globalThis.fetch = async (url, init = {}) => {
    const method = init.method ?? "GET";
    const u = String(url);
    if (method === "POST" && u.includes("/api/geometry/box")) {
      state.boxPosts += 1;
      if (failBoxAt && state.boxPosts === failBoxAt) {
        return { ok: false, status: 400, text: async () => "kernel refused: degenerate box" };
      }
      // Body carries the cheap embedded verdict → api() stashes it → okp reuses it.
      return {
        ok: true,
        status: 200,
        text: async () =>
          JSON.stringify({
            object: { id: `uuid-${state.boxPosts}` },
            // The kernel's embedded certificate: an uncertified body reads NO
            // VERDICT (core.ts perceptionFromBody), never SOUND from validity.
            sound: true,
            cert: { sound: true, brep_valid: true, watertight: true, manifold: true, boundary_edges: 0, nonmanifold_edges: 0 },
            valid: true,
            watertight: true,
            face_count: 6,
            volume: 1000,
            dims: [10, 10, 5],
          }),
      };
    }
    if (method === "GET" && u.endsWith("/api/agent/parts")) {
      return { ok: true, status: 200, text: async () => JSON.stringify([{ id: 1 }]) };
    }
    if (method === "GET" && u.includes("/api/agent/parts/")) {
      return {
        ok: true,
        status: 200,
        text: async () =>
          JSON.stringify({ location: { center_world: [0, 0, 2.5], dimensions_world: [10, 10, 5] } }),
      };
    }
    return { ok: true, status: 200, text: async () => "{}" };
  };
  return { state, restore: () => (globalThis.fetch = real) };
}

const boxOp = (w = 10) => ({ tool: "create_box", args: { width: w, depth: 10, height: 5 } });

// The intent gate (gates.ts, 2026-08-01) refuses solid-mutating ops until a
// named intent checkpoint is open — session-wide (module state), so opening
// one here, through the REAL checkpoint path under a canned fetch, covers
// every cad_program block below.
{
  const { table } = buildTableWithControls();
  const { restore } = installBoxMock();
  try {
    const res = await table.get("timeline_checkpoint").handler({
      name: "S3/S4 fixture: 10x10x5 boxes for ledger + certificate proofs",
      branch: "main",
    });
    if (res?.isError) fail(`intent fixture checkpoint failed: ${res.content?.[0]?.text}`);
  } finally {
    restore();
  }
}

console.log("(a) cad_program: invalid 3rd op → typed validation report, ZERO executed");
{
  const { table } = buildTableWithControls();
  const { state, restore } = installBoxMock();
  try {
    const ops = [
      boxOp(1),
      boxOp(2),
      { tool: "create_box", args: { width: 5, depth: 5 } }, // missing required `height`
      boxOp(4),
      boxOp(5),
    ];
    const res = await table.get("cad_program").handler({ name: "p", ops });
    const rep = jsonOf(res);
    if (res.isError && rep.stage === "validation" && rep.executed === 0)
      pass("invalid batch refused at validation stage, executed=0");
    else fail(`expected validation-stage refusal: ${JSON.stringify(rep)}`);

    if (rep.errors?.length === 1 && rep.errors[0].index === 2)
      pass(`per-op report names exactly op index 2: "${rep.errors[0].reason.slice(0, 60)}…"`);
    else fail(`validation errors wrong: ${JSON.stringify(rep.errors)}`);

    if (state.boxPosts === 0) pass("ZERO backend calls made — nothing executed before the whole batch validated");
    else fail(`expected 0 box POSTs, got ${state.boxPosts}`);
  } finally {
    restore();
  }
}

console.log("(b) cad_program: 3rd op fails at execution → ledger [ok,ok,err], completed=2, 4-5 not attempted");
{
  const { table } = buildTableWithControls();
  const { state, restore } = installBoxMock({ failBoxAt: 3 });
  try {
    const ops = [boxOp(1), boxOp(2), boxOp(3), boxOp(4), boxOp(5)];
    // atomic:false — this block pins the NON-atomic stop contract (the
    // completed prefix stays live, "no rollback"); test/program_atomic.test.mjs
    // covers the atomic default.
    const res = await table.get("cad_program").handler({ ops, atomic: false });
    const led = jsonOf(res);
    if (led.completed === 2 && led.total === 5 && led.stopped_at === 2)
      pass("ledger: completed=2, total=5, stopped_at=2");
    else fail(`ledger counts wrong: ${JSON.stringify({ completed: led.completed, total: led.total, stopped_at: led.stopped_at })}`);

    const shape = led.ops.map((o) => (o.ok ? "ok" : "err"));
    if (led.ops.length === 3 && setEq(shape, ["ok", "err"]) && shape[0] === "ok" && shape[1] === "ok" && shape[2] === "err")
      pass("ledger.ops = [ok, ok, err] (only attempted ops recorded)");
    else fail(`ledger.ops shape wrong: ${JSON.stringify(shape)}`);

    if (led.ops[2].error && led.ops[2].error.includes("400"))
      pass(`stopped op carries the typed backend error: "${led.ops[2].error.slice(0, 50)}…"`);
    else fail(`stopped op missing typed error: ${JSON.stringify(led.ops[2])}`);

    // The mock recorded exactly 3 box POSTs — ops 4 & 5 were never attempted.
    if (state.boxPosts === 3) pass("backend saw exactly 3 box POSTs — ops 4 & 5 never attempted (state matches ledger)");
    else fail(`expected 3 box POSTs, got ${state.boxPosts}`);

    if (led.ok === false && led.note.toLowerCase().includes("no rollback"))
      pass("ledger is honest: ok=false, note states no rollback / state matches the ledger");
    else fail(`ledger honesty note wrong: ${led.note}`);
  } finally {
    restore();
  }
}

console.log("(c) cad_program: ok ops carry the op's own soundness certificate");
{
  const { table } = buildTableWithControls();
  const { restore } = installBoxMock();
  try {
    // atomic:false — the box mock models no timeline for a rollback baseline;
    // this block is about certificates, not rollback.
    const res = await table.get("cad_program").handler({ ops: [boxOp(1), boxOp(2)], atomic: false });
    const led = jsonOf(res);
    const allCertified = led.ops.length === 2 && led.ops.every((o) => o.ok && typeof o.certificate === "string" && o.certificate.includes("SOUND"));
    if (led.ok === true && allCertified)
      pass(`both ok ops carry a SOUND certificate: "${led.ops[0].certificate.slice(0, 48)}…"`);
    else fail(`certificates missing/incomplete: ${JSON.stringify(led.ops)}`);
  } finally {
    restore();
  }
}

console.log("(d) cad_program: recursion + destructive guards (refused at validation)");
{
  const { table } = buildTableWithControls();

  // recursion: meta/composition tools cannot be ops.
  const metaRes = await table.get("cad_program").handler({
    ops: [
      { tool: "invoke", args: {} },
      { tool: "workbench", args: { mode: "status" } },
      { tool: "cad_program", args: { ops: [] } },
    ],
  });
  const metaRep = jsonOf(metaRes);
  const flaggedMeta = new Set((metaRep.errors ?? []).map((e) => e.tool));
  if (metaRes.isError && metaRep.executed === 0 && ["invoke", "workbench", "cad_program"].every((t) => flaggedMeta.has(t)))
    pass("meta ops (invoke/workbench/cad_program) refused as program ops, executed=0");
  else fail(`meta guard failed: ${JSON.stringify(metaRep.errors)}`);

  // destructive blocked without the flag.
  const destRes = await table.get("cad_program").handler({
    ops: [boxOp(1), { tool: "delete_part", args: { part_id: 1 } }],
  });
  const destRep = jsonOf(destRes);
  const delErr = (destRep.errors ?? []).find((e) => e.tool === "delete_part");
  if (destRes.isError && destRep.executed === 0 && delErr && delErr.reason.includes("allow_destructive"))
    pass("delete_part refused without allow_destructive (footgun guard), executed=0");
  else fail(`destructive guard failed: ${JSON.stringify(destRep.errors)}`);

  // allow_destructive clears the destructive guard (proven at validation: a
  // DIFFERENT invalid op stops the batch, and delete_part is NOT among the errors).
  const allowRes = await table.get("cad_program").handler({
    allow_destructive: true,
    ops: [
      { tool: "delete_part", args: { part_id: 1 } },
      { tool: "create_box", args: { depth: 1, height: 1 } }, // invalid: missing width
    ],
  });
  const allowRep = jsonOf(allowRes);
  const errTools = new Set((allowRep.errors ?? []).map((e) => e.tool));
  if (allowRes.isError && errTools.has("create_box") && !errTools.has("delete_part"))
    pass("allow_destructive:true clears the delete_part guard (only the genuinely-invalid op is flagged)");
  else fail(`allow_destructive did not clear the guard: ${JSON.stringify(allowRep.errors)}`);
}

console.log(failures === 0 ? "\nPASS — S3/S4 invariants hold" : `\nFAIL — ${failures} problem(s)`);
process.exit(failures === 0 ? 0 : 1);

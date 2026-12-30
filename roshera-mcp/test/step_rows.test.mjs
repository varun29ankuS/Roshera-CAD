/**
 * Step rows are written by the server, one per operation (Blackboard round
 * B2, 2026-12-21).
 *
 * Varun 12-21: the board should show "each line of work that is executed
 * ...with limited text". B1 gave the board a ```roshera:step``` row, but a
 * row existed only when the agent remembered to write one. Here the dispatch
 * point (registry.ts `ToolTable.add`) writes it, from the operation's own
 * result:
 *   - one row per operation; read-only tools write nothing;
 *   - a refused operation gives ONE refused row and no refusal card;
 *   - a board that is down, erroring or hanging never changes what the tool
 *     returns to the agent;
 *   - a cad_program of N steps gives N rows, and never a done tick for a
 *     step its rollback undid;
 *   - every row fits the 48-character limit by construction.
 *
 * Exercises the REAL modules (compiled src -> test/.build) against a stub
 * backend that records every notebook write.
 *
 *   Build:  npx tsc -p tsconfig.json --outDir test/.build
 *   Run:    node test/step_rows.test.mjs
 */

import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const UUID = "5a5a5a5a-0000-4000-8000-0000000000b2";

/** Every notebook write the stub received (the line text). */
let boardTexts = [];
/** How the stub answers a notebook write: ok | error | drop | hang. */
let boardMode = "ok";
/** How the stub answers a fillet: ok | refuse. */
let filletMode = "ok";
/** Fillet requests that reached the backend. */
let filletPosts = 0;

const BLEND_REFUSAL = {
  success: false,
  error_code: "blend_failed",
  error:
    "blend failed: radius 6 exceeds the local curvature limit 4.2 at edge 23 -- the rolling ball " +
    "would leave the face before it reaches the far edge, so no fillet of that size exists there",
  retryable: false,
  details: { failure: { type: "RadiusExceedsCurvature", r_max: 4.2, r_requested: 6, edge: 23 } },
};

const stub = http.createServer((req, res) => {
  const url = req.url ?? "";
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : undefined;
    const send = (status, payload) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(payload));
    };
    if (req.method === "POST" && url === "/api/blackboard/entries") {
      boardTexts.push(body?.text);
      if (boardMode === "error") return send(500, { error: "notebook store unavailable" });
      if (boardMode === "drop") return req.socket.destroy();
      if (boardMode === "hang") return; // never answers
      return send(200, { id: `bb-${boardTexts.length}`, text: body?.text, author: "agent" });
    }
    if (req.method === "POST" && url === "/api/timeline/checkpoint") return send(200, { id: "cp-1", name: body?.name });
    if (req.method === "GET" && url === "/api/timeline/sessions") return send(200, { sessions: [], count: 0 });
    if (req.method === "GET" && url === "/api/document/units") return send(200, { unit: "mm" });
    if (req.method === "GET" && url === "/api/scene/snapshot") {
      return send(200, { objects: [{ id: UUID, analytical_geometry: { solid_id: 7 } }] });
    }
    if (req.method === "POST" && url === "/api/geometry/box") {
      return send(200, { success: true, solid_id: 7, object: { id: UUID } });
    }
    if (req.method === "GET" && url === "/api/agent/parts") return send(200, [{ id: 7 }]);
    if (req.method === "GET" && url === "/api/agent/parts/7") {
      return send(200, {
        id: 7,
        volume: 153600,
        topology: { face_count: 6 },
        location: { center_world: [0, 0, 8], dimensions_world: [120, 80, 16] },
      });
    }
    if (req.method === "GET" && url === "/api/agent/parts/7/perception") {
      return send(200, { sound: true, brep_valid: true, watertight: true, manifold: true, volume: 153600 });
    }
    if (req.method === "POST" && url === "/api/geometry/fillet") {
      filletPosts++;
      if (filletMode === "refuse") return send(422, BLEND_REFUSAL);
      return send(200, {
        success: true,
        solid_id: 7,
        object: { id: UUID },
        filleted_edges: [5, 6, 8, 9],
        skipped_edges: [],
        stats: { triangle_count: 400 },
      });
    }
    send(404, {});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;
// The board write is bounded by the short perception budget; keep it short here.
process.env.ROSHERA_MCP_PERCEPTION_TIMEOUT_MS = "400";

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { READ_TOOLS } = await import(pathToFileURL(join(HERE, ".build", "effects.js")).href);
const blackboard = await import(pathToFileURL(join(HERE, ".build", "tools", "blackboard.js")).href);
const table = buildTable();
const call = (name, args) => table.get(name).handler(args, {});

const FENCE_RE = /```roshera:step\n([\s\S]*?)\n```/g;
/** Every step row written since the last reset, parsed. */
const rows = () => boardTexts.flatMap((t) => [...String(t).matchAll(FENCE_RE)].map((m) => JSON.parse(m[1])));
const reset = () => {
  boardTexts = [];
  boardMode = "ok";
  filletMode = "ok";
};
const loadRows = () => import(pathToFileURL(join(HERE, ".build", "step_rows.js")).href);
/** The board write never holds up the call, so a check waits for it here. */
const flushed = async () => (await loadRows()).stepRowsFlushed();
/** A result as a tool returns it: one JSON text block. */
const resultOf = (payload) => ({ content: [{ type: "text", text: JSON.stringify(payload) }] });

let failures = 0;
async function check(name, fn) {
  try {
    await fn();
    console.log(`  PASS  ${name}`);
  } catch (e) {
    failures++;
    console.error(`  FAIL  ${name}\n        ${e.message}`);
  }
}

const cp = await call("timeline_checkpoint", { name: "plate 120 x 80 x 16 with four rounded corners", branch: "main" });
assert.notEqual(cp.isError, true, JSON.stringify(cp));

await check("one operation writes exactly one row, from its own result", async () => {
  reset();
  const r = await call("create_box", { plane: "xy", cx: 0, cy: 0, width: 120, depth: 80, height: 16, name: "base plate" });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  await flushed();
  const got = rows();
  assert.equal(got.length, 1, `rows: ${JSON.stringify(boardTexts)}`);
  assert.equal(got[0].op, "box");
  assert.equal(got[0].status, "done");
  assert.equal(got[0].value, "120 × 80 × 16", "the size the part report gave");
  assert.equal(got[0].part_id, 7);
  assert.equal(boardTexts.length, 1, "one notebook line");
});

await check("a fillet row names the edges the kernel built and its radius", async () => {
  reset();
  const r = await call("fillet_edges", { part_id: 7, radius: 3, edge_ids: [5, 6, 8, 9] });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  await flushed();
  const got = rows();
  assert.equal(got.length, 1);
  assert.deepEqual([got[0].op, got[0].title, got[0].value, got[0].status], ["fillet", "Fillet 4 edges", "R3", "done"]);
});

await check("read-only tools write nothing", async () => {
  reset();
  await call("list_parts", {});
  await call("get_part", { part_id: 7 });
  await call("find_tool", { query: "round the edges of the plate" });
  await call("describe_tool", { name: "fillet_edges" });
  await call("kb_lookup", { kind: "playbook", key: "concepts" });
  await call("blackboard_list", {});
  await flushed();
  assert.deepEqual(boardTexts, [], "no notebook write");
});

await check("a refused operation gives ONE refused row with its typed reason, and no refusal card", async () => {
  reset();
  filletMode = "refuse";
  const r = await call("fillet_edges", { part_id: 7, radius: 6, edge_ids: [23] });
  assert.equal(r.isError, true);
  await flushed();
  const got = rows();
  assert.equal(got.length, 1, `rows: ${JSON.stringify(boardTexts)}`);
  assert.equal(got[0].status, "refused");
  assert.equal(got[0].op, "fillet");
  assert.ok(got[0].reason && !got[0].reason.includes("\n") && [...got[0].reason].length <= blackboard.STEP_REASON_MAX, got[0].reason);
  assert.match(got[0].detail ?? "", /blend_failed/, "the typed code is behind the row's arrow");
  assert.ok((got[0].detail ?? "").includes(BLEND_REFUSAL.error), "the full reason, verbatim, behind the arrow");
  assert.equal(boardTexts.length, 1, "one line");
  assert.ok(!boardTexts.some((t) => /```roshera:refusal/.test(t)), "no refusal card beside the row");
});

await check("a call the gate refuses (an identical re-issue of a refused call) gives one refused row too", async () => {
  // Overlapping holes are refused typed before any kernel work; the refusal
  // cache (gates.ts, the dispatch gate) then answers the identical re-issue
  // itself, without running the tool.
  const overlapping = { part_id: 7, count: 8, ring_r: 5, hole_r: 4, depth: 5 };
  const first = await call("drill_pattern", overlapping);
  assert.equal(first.isError, true, JSON.stringify(first));
  await flushed();
  reset();
  const r = await call("drill_pattern", overlapping);
  assert.equal(r.isError, true);
  assert.ok(r.content.some((c) => /\[refusal cache\]/.test(c.text ?? "")), "the gate answered, not the tool");
  await flushed();
  const got = rows();
  assert.equal(got.length, 1, `rows: ${JSON.stringify(boardTexts)}`);
  assert.deepEqual([got[0].op, got[0].title, got[0].status], ["hole", "Hole ×8", "refused"]);
  assert.match(got[0].reason ?? "", /adjacent holes intersect|REFUSED/);
});

await check("a board that errors, drops or hangs leaves the tool's result byte-identical, and never slows it", async () => {
  const results = {};
  const ms = {};
  for (const mode of ["ok", "error", "drop", "hang"]) {
    reset();
    boardMode = mode;
    const t0 = performance.now();
    const r = await call("create_box", { plane: "xy", cx: 0, cy: 0, width: 120, depth: 80, height: 16 });
    ms[mode] = performance.now() - t0;
    results[mode] = JSON.stringify(r);
    await flushed();
    assert.equal(boardTexts.length, 1, `${mode}: the write was attempted`);
  }
  assert.equal(results.error, results.ok, "board 500");
  assert.equal(results.drop, results.ok, "board connection dropped");
  assert.equal(results.hang, results.ok, "board never answers");
  assert.ok(!/roshera:step|bb-1|blackboard/.test(results.ok), "the result says nothing about the board");
  // The board's budget here is 400 ms: a call that waited for the hung write
  // would take at least that much longer than the same call with a live board.
  assert.ok(ms.hang < ms.ok + 250, `a hung board held the call: ${JSON.stringify(ms)}`);
});

await check("a cad_program of 3 steps gives 3 rows (and none for the program itself)", async () => {
  reset();
  const r = await call("cad_program", {
    name: "three plates",
    ops: [
      { tool: "create_box", args: { width: 10, depth: 10, height: 2 } },
      { tool: "create_box", args: { width: 20, depth: 10, height: 2 } },
      { tool: "fillet_edges", args: { part_id: 7, radius: 1, edge_ids: [5, 6, 8, 9] } },
    ],
  });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  await flushed();
  const got = rows();
  assert.equal(got.length, 3, `rows: ${JSON.stringify(boardTexts)}`);
  assert.deepEqual(got.map((s) => s.op), ["box", "box", "fillet"]);
  assert.ok(got.every((s) => s.status === "done"));
  assert.equal(boardTexts.length, 1, "one notebook line for the whole program");
});

await check("invoke runs the operation once and writes one row", async () => {
  reset();
  const r = await call("invoke", { name: "create_box", args: { width: 30, depth: 30, height: 5 } });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  await flushed();
  assert.equal(rows().length, 1, `rows: ${JSON.stringify(boardTexts)}`);
});

await check("a program stopped by a refusal shows no done tick for work its rollback reached", async () => {
  reset();
  filletMode = "refuse";
  const r = await call("cad_program", {
    name: "plate then an impossible round",
    ops: [
      { tool: "create_box", args: { width: 40, depth: 30, height: 6 } },
      { tool: "fillet_edges", args: { part_id: 7, radius: 9, edge_ids: [23] } },
    ],
  });
  assert.equal(r.isError, true);
  await flushed();
  const got = rows();
  assert.ok(got.length >= 2, `rows: ${JSON.stringify(boardTexts)}`);
  assert.ok(!got.some((s) => s.status === "done" && s.op === "box"), `the rolled-back box is not ticked done: ${JSON.stringify(got)}`);
  assert.ok(got.some((s) => s.op === "fillet" && s.status === "refused"), "the refused step is shown");
});

await check("the operation list: every name is a registered, non-read tool", async () => {
  const { STEP_ROW_TOOLS } = await loadRows();
  const names = Object.keys(STEP_ROW_TOOLS);
  assert.ok(names.length >= 20, `${names.length} operations`);
  for (const n of names) {
    assert.ok(table.has(n), `${n} is registered`);
    assert.ok(!READ_TOOLS.has(n), `${n} is not a read tool`);
  }
  for (const n of ["cad_program", "invoke", "find_tool", "describe_tool", "workbench", "blackboard_add_entry", "timeline_checkpoint", "ask_choice"]) {
    assert.ok(!names.includes(n), `${n} writes no row of its own`);
  }
});

await check("every row fits 48 characters by construction, even for extreme arguments", async () => {
  const { STEP_ROW_TOOLS, stepRowFor } = await loadRows();
  const big = 1e12 + 0.123456;
  const longName = "n".repeat(300);
  const args = {
    width: big, depth: big, height: big, radius: big, base_radius: big, top_radius: big, distance: -big,
    thickness: big, count: 64, hole_r: big, ring_r: big, angle_deg: big, angle: big, op: "difference",
    tools: Array.from({ length: 40 }, (_, i) => `t${i}`), part_ids_b: [1, 2, 3], sections: [[], [], []],
    translation: [big, -big, big], rotation: { axis: [0, 0, 1], angle_deg: big }, format: "STEP",
    name: longName, part_id: 2 ** 31 - 1, edge_ids: Array.from({ length: 9999 }, (_, i) => i),
  };
  const result = {
    content: [{
      type: "text",
      text: JSON.stringify({
        part_id: 2 ** 31 - 1,
        holes: 64,
        filleted_edges: Array.from({ length: 9999 }, (_, i) => i),
        chamfered_edges: Array.from({ length: 9999 }, (_, i) => i),
        placement: { dimensions_world: [big, big, big] },
        imported: Array.from({ length: 999 }, () => ({})),
        parts_exported: 9999,
        perception: "SOUND ✓ brep",
      }),
    }],
  };
  const refused = { isError: true, content: [{ type: "text", text: "ERROR: " + "why ".repeat(400) + "\nsecond line" }] };
  for (const name of Object.keys(STEP_ROW_TOOLS)) {
    for (const r of [result, refused]) {
      const row = stepRowFor(name, args, r);
      assert.ok(row, `${name} gives a row`);
      assert.equal(blackboard.stepRefusal(row), null, `${name}: ${JSON.stringify(row)}`);
    }
  }
});

await check("a tick is earned: done only on a SOUND verdict, or for an operation that has none to give", async () => {
  const { stepRowFor } = await loadRows();
  const box = { width: 10, depth: 10, height: 2 };
  const status = (payload, tool = "create_box", args = box) => stepRowFor(tool, args, resultOf(payload))?.status;
  assert.equal(status({ part_id: 7, perception: "SOUND ✓ brep·watertight·manifold | V=200 mm³" }), "done");
  assert.equal(status({ part_id: 7, perception: "⚠ cert unavailable: timed out after 4000ms" }), "unchecked", "a perception that timed out is not a tick");
  assert.equal(status({ part_id: 7, perception: "perception disabled" }), "unchecked", "an unknown verdict is not a tick");
  assert.equal(status({ part_id: 7, perception: "NO VERDICT — certificate not run for this result" }), "unchecked");
  assert.equal(status({ part_id: 7, perception: "UNSOUND ✗ failed: watertight" }), "failed");
  assert.equal(
    status({ part_id: 7, perception: "⚠ FIDELITY ✗ box: height -10% (requested 2, measured 1.8) | SOUND ✓ brep" }),
    "unsure",
    "sound, but not the size asked for, is a deviation",
  );
  assert.equal(
    status({ ok: false, imported: [{ part_id: 9 }], perception: "SOUND ✓ brep" }, "import_step", {}),
    "failed",
    "a result that says ok:false is never ticked",
  );
  assert.equal(status({ saved_to: "C:/x.step", format: "STEP", parts_exported: 1 }, "export_part", { format: "STEP" }), "done");
  const skipped = stepRowFor(
    "fillet_edges",
    { part_id: 7, radius: 3, edge_ids: [1, 2] },
    resultOf({ part_id: 7, filleted_edges: [1], skipped_edges: [{ edge: 2, reason: "too tight" }], perception: "SOUND ✓ brep" }),
  );
  assert.equal(skipped.status, "unsure", "an edge left unrounded is a deviation, not a clean tick");
  assert.match(skipped.reason ?? "", /skipped/);
  // A crash is not a refusal: a 5xx that carries a catalogue body (so fail()
  // lifts its error_code) is a failed row, not the kernel declining.
  const crashBody = JSON.stringify({ success: false, error_code: "internal_error", error: "kernel panicked in blend", retryable: true });
  const crashed = {
    isError: true,
    content: [{ type: "text", text: `ERROR: POST /api/geometry/fillet → 500: ${crashBody}` }],
    structuredContent: { reason: `POST /api/geometry/fillet → 500: ${crashBody}`, error_code: "internal_error", retryable: true },
  };
  assert.equal(stepRowFor("fillet_edges", { part_id: 7, radius: 3 }, crashed)?.status, "failed");
});

await check("a round between faces, one sized by its reach, and a distance per edge say so", async () => {
  const { stepRowFor } = await loadRows();
  const row = (tool, args, out) => {
    const r = stepRowFor(tool, { part_id: 7, ...args }, resultOf({ part_id: 7, ...out }));
    return [r?.title, r?.value];
  };
  const built = { filleted_edges: [1, 2], skipped_edges: [] };
  assert.deepEqual(row("fillet_edges", { faces: [4, 6], radius: 3 }, built), ["Fillet between faces", "R3"]);
  assert.equal(row("fillet_edges", { faces: [4, 5, 6] }, built)[0], "Full round");
  assert.deepEqual(row("fillet_edges", { edge_ids: [1, 2], reach: 2 }, built), ["Fillet 2 edges", "reach 2"]);
  const own = row("chamfer_edges", { edge_ids: [1, 2], distances: [2, 3] }, { chamfered_edges: [1, 2] });
  assert.deepEqual(own, ["Chamfer 2 edges", "C2 / 3"]);
});

await check("a delete row does not name the part it removed as the part the work ended on", async () => {
  const { stepRowFor } = await loadRows();
  const del = stepRowFor("delete_part", { part_id: 7 }, resultOf({ deleted: true }));
  assert.equal(del?.title, "Delete part 7");
  assert.equal(del?.part_id, undefined);
  assert.equal(stepRowFor("clear_parts", { confirm: true }, resultOf({ cleared: 3 }))?.part_id, undefined);
});

await check("a complete rollback folds the undone steps, but never an exported file it cannot undo", async () => {
  const { settleProgramRows } = await loadRows();
  const rowsIn = [
    { op: "box", title: "Box", value: "10 × 10 × 2", status: "done" },
    { op: "export", title: "Export STEP", value: "1 part", status: "done" },
    { op: "fillet", title: "Fillet 1 edge", value: "R9", status: "refused", reason: "too big" },
  ];
  const out = settleProgramRows(rowsIn, { isError: true, structuredContent: { ok: false, rollback: { complete: true } } });
  assert.ok(out.some((r) => r.op === "export" && r.status === "done"), `the file stays on disk: ${JSON.stringify(out)}`);
  assert.ok(!out.some((r) => r.op === "box"), "the undone box is not shown as built");
  const undo = out.find((r) => /^Undo/.test(r.title));
  assert.equal(undo?.title, "Undo ×1 step");
  assert.ok(out.some((r) => r.op === "fillet" && r.status === "refused"));
});

stub.close();
if (failures > 0) {
  console.error(`\n${failures} check(s) failed`);
  process.exit(1);
}
console.log("\nPASS — each operation writes one step row; the board never changes a result");
process.exit(0);

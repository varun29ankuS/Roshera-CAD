/**
 * The part-graph tools (plan Task 10): a begun node rides every call as
 * X-Roshera-Node until the node is completed; the one-line verdict shows the
 * graph's progress and what the call changed; the tools stay off the
 * resident surface, and approval is no tool at all (D7).
 *
 *   npm run test:gates:build
 *   node test/part_graph_tools.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const seen = [];
const stub = http.createServer((req, res) => {
  seen.push({ url: req.url ?? "", node: req.headers["x-roshera-node"] ?? null });
  res.writeHead(200, { "Content-Type": "application/json" });
  res.end(JSON.stringify({ ok: true }));
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;

const build = (f) => pathToFileURL(join(HERE, ".build", f)).href;
const { buildTable, CORE_SURFACE, META_SURFACE, MINIMAL_SURFACE } = await import(build("surface.js"));
const { api, compactVerdict } = await import(build("core.js"));
const table = buildTable();
const call = (name, args = {}) => table.get(name).handler(args, {});

let failed = 0;
async function check(name, fn) {
  try {
    await fn();
    console.log(`ok   ${name}`);
  } catch (e) {
    failed += 1;
    console.log(`FAIL ${name}\n     ${e?.message ?? e}`);
  }
}

await check("node_begin_sends_the_node_header_until_complete", async () => {
  seen.length = 0;
  await api("GET", "/api/parts");
  assert.equal(seen.at(-1).node, null, "no node before part_node_begin");
  await call("part_node_begin", { node: "T2" });
  await api("POST", "/api/geometry/box", { width: 1, depth: 1, height: 1 });
  assert.equal(seen.at(-1).node, "T2", "the begun node rides the call");
  await call("part_node_complete", { node: "T2" });
  const complete = seen.find((s) => s.url === "/api/part-graph/node/complete");
  assert.ok(complete, "part_node_complete posts the completion");
  await api("POST", "/api/geometry/box", { width: 1, depth: 1, height: 1 });
  assert.equal(seen.at(-1).node, null, "completed: the next call is made for no node");
});

await check("compact_verdict_shows_part_graph_progress", async () => {
  const line = compactVerdict({
    sound: true,
    brep_valid: true,
    part_graph: {
      progress: { verified: 3, total: 7 },
      alert: "T4 Bolt hole deviates: diameter 8.2 vs 8",
      ready: ["T5", "T6"],
      todo: [],
      unplanned: [],
      complete: false,
    },
  });
  assert.match(line, /part graph: 3\/7 verified · ⚠ T4 Bolt hole deviates: diameter 8\.2 vs 8 · next: T5, T6/);
  // No part graph, no line: never invented.
  assert.doesNotMatch(compactVerdict({ sound: true, brep_valid: true }), /part graph/);
});

await check("compact_verdict_shows_what_changed", async () => {
  const face = (i) => ({ pid: `f${i}`, face: i, solid: 0, surface: "Plane" });
  const line = compactVerdict({
    sound: true,
    brep_valid: true,
    changes: {
      baseline: true,
      faces_created: [face(1), face(2), face(3), face(4), face(5)],
      faces_modified: [face(6), face(7)],
      faces_deleted: [],
      solids_created: [],
      solids_modified: [{ pid: "s0", solid: 0 }],
      solids_deleted: [],
      unidentified_faces: 0,
    },
  });
  assert.match(line, /changed: \+5 faces, ~2 faces, −0 faces, \+0 solids, ~1 solid, −0 solids/);
  assert.match(line, /f1, f2, f3, f4, f5, f6 \+2 more/, "six ids, then the rest counted");
  assert.match(
    compactVerdict({ sound: true, brep_valid: true, changes: { baseline: false } }),
    /changed: first report, nothing to compare/,
  );
  assert.doesNotMatch(compactVerdict({ sound: true, brep_valid: true }), /changed:/);
});

await check("part_graph_is_not_resident", async () => {
  for (const name of ["part_target_declare", "part_target_amend", "part_node_begin", "part_node_complete", "part_graph"]) {
    assert.ok(table.get(name), `${name} is in the table`);
    assert.ok(!CORE_SURFACE.includes(name), `${name} is not core-resident`);
    assert.ok(!META_SURFACE.includes(name), `${name} is not meta`);
    assert.ok(!MINIMAL_SURFACE.includes(name), `${name} is not on the minimal surface`);
  }
  // A person approves and waives in the app; no tool can.
  assert.equal(table.get("part_target_approve"), undefined);
  assert.equal(table.get("part_target_waive"), undefined);
});

stub.close();
if (failed > 0) {
  console.log(`${failed} failed`);
  process.exit(1);
}
console.log("all passed");

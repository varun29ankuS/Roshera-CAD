/**
 * `fillet_edges` reports the edges the kernel BUILT, never the request.
 *
 * The defect (NIST CTC 01, defect d, 2026-12-04): the kernel dropped listed
 * edges it could not round, and this tool answered `filleted_edges: edges`
 * — the request echoed back — so an agent read a skipped edge as rounded.
 * The api-server now answers `filleted_edges` from the kernel's own report
 * and `skipped_edges` with each reason; this tool must carry those through.
 *
 * Driven through the REAL dispatch stack (ToolTable wrapper + gates + the
 * real handler + core.ts), against a stub answering as the server does:
 *
 *   (f1) the result's filleted_edges is the server's built list, not the
 *        edge_ids sent, and skipped_edges carries the server's reasons;
 *   (f2) a server answer with no report gives filleted_edges null — no guess;
 *   (f4) the corner shape asked for (`mixed_corner`) reaches the server;
 *   (f3) the premise holds in the server source: the endpoint answers
 *        `filleted_edges` and `skipped_edges` from the kernel report.
 *
 *     npm run test:gates:build && node test/fillet_echo.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const UUID = "5a5a5a5a-0000-4000-8000-0000000000f1";

let seen = [];
let answerReport = true;

const stub = http.createServer((req, res) => {
  const url = req.url ?? "";
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : undefined;
    seen.push({ method: req.method, url, body });
    const send = (status, payload) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(payload));
    };
    if (req.method === "POST" && url === "/api/timeline/checkpoint") {
      return send(200, { id: "cp-1", name: body?.name });
    }
    if (req.method === "POST" && url === "/api/blackboard/entries") {
      return send(200, { id: "bb-1", text: body?.text, author: "agent" });
    }
    if (req.method === "GET" && url === "/api/document/units") return send(200, { unit: "mm" });
    if (req.method === "GET" && url === "/api/scene/snapshot") {
      return send(200, { objects: [{ id: UUID, analytical_geometry: { solid_id: 7 } }] });
    }
    if (req.method === "POST" && url === "/api/geometry/fillet") {
      // main.rs::fillet_edges_endpoint answer (the fields this tool reads).
      const answer = {
        success: true,
        solid_id: 7,
        object: { id: UUID, name: "Fillet 7", objectType: "fillet" },
        stats: { triangle_count: 100 },
      };
      if (answerReport) {
        answer.filleted_edges = [5, 6, 8];
        answer.skipped_edges = [
          { edge: 7, reason: { kind: "radius_exceeds_neighbour", radius: 20, neighbour_edge: 21, neighbour_length: 14.142 } },
          { edge: 9, reason: { kind: "radius_exceeds_neighbour", radius: 20, neighbour_edge: 21, neighbour_length: 14.142 } },
        ];
      }
      return send(200, answer);
    }
    send(404, {});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;
process.env.ROSHERA_MCP_PERCEPTION_TIMEOUT_MS = "500";

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const table = buildTable();
const call = (name, args) => table.get(name).handler(args, {});
const jsonOf = (result) => JSON.parse(result.content[0].text);

let passed = 0;
const check = async (label, fn) => {
  await fn();
  passed += 1;
  console.log(`  ok - ${label}`);
};

const cp = await call("timeline_checkpoint", {
  name: "round the pentagon plate's five vertical edges R20",
  branch: "main",
});
assert.notEqual(cp.isError, true, JSON.stringify(cp));

await check("(f1) filleted_edges is what the server says was built", async () => {
  seen = [];
  const result = await call("fillet_edges", { part_id: 7, radius: 20, edge_ids: [5, 6, 7, 8, 9] });
  assert.notEqual(result.isError, true, result.content[0].text);
  const sent = seen.find((s) => s.url === "/api/geometry/fillet");
  assert.deepEqual(sent.body.edges, [5, 6, 7, 8, 9], "the request carried all five");
  const out = jsonOf(result);
  assert.deepEqual(out.filleted_edges, [5, 6, 8], "the request was echoed, not the report");
  assert.deepEqual(
    out.skipped_edges.map((s) => s.edge),
    [7, 9],
    "the skipped edges and their reasons are carried through",
  );
  assert.equal(out.skipped_edges[0].reason.kind, "radius_exceeds_neighbour");
});

await check("(f2) no report from the server gives null, not the request", async () => {
  answerReport = false;
  const result = await call("fillet_edges", { part_id: 7, radius: 20, edge_ids: [5, 6] });
  answerReport = true;
  assert.notEqual(result.isError, true, result.content[0].text);
  const out = jsonOf(result);
  assert.equal(out.filleted_edges, null);
  assert.deepEqual(out.skipped_edges, []);
});

await check("(f4) the corner shape asked for is sent, and none is sent when none is", async () => {
  const sentFor = async (extra) => {
    seen = [];
    const r = await call("fillet_edges", { part_id: 7, radius: 20, edge_ids: [5], ...extra });
    assert.notEqual(r.isError, true, r.content[0].text);
    return seen.find((s) => s.url === "/api/geometry/fillet").body;
  };
  assert.equal((await sentFor({ mixed_corner: "raised" })).mixed_corner, "raised");
  assert.equal("mixed_corner" in (await sentFor({})), false);
});

await check("(f3) the server answers the kernel's report", async () => {
  const main = readFileSync(
    join(HERE, "..", "..", "roshera-backend", "api-server", "src", "main.rs"),
    "utf8",
  );
  const start = main.indexOf("async fn fillet_edges_endpoint(");
  assert.ok(start > 0, "fillet_edges_endpoint is no longer in main.rs");
  const end = main.indexOf("\nasync fn ", start + 10);
  const fn = main.slice(start, end);
  // The kernel call lives in `fillet_apply`, shared with the preview route
  // (1231a0ba): the endpoint calls it, and it calls the reporting entry point.
  assert.match(fn, /fillet_apply\(/, "the endpoint builds through fillet_apply");
  const applyAt = main.indexOf("fn fillet_apply(");
  assert.ok(applyAt > 0, "fillet_apply is no longer in main.rs");
  const apply = main.slice(applyAt, main.indexOf("\nfn ", applyAt + 10));
  assert.match(apply, /fillet_edges_reported as kernel_fillet/, "fillet_apply calls the reporting entry point");
  assert.match(fn, /"filleted_edges": filleted_edges/);
  assert.match(fn, /"skipped_edges": skipped_edges/);
});

stub.close();
console.log(`\nfillet_echo: ${passed} checks passed`);

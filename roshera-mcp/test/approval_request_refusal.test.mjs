/**
 * An agent's value change waits on a person (backend policy
 * `authority.agent_value_needs_human`, 2026-11-30): the 403 names the
 * approval request it opened (`details.approval_request`). The tool's
 * refusal text must tell the agent the request id, that the person approves
 * it in the Roshera app, and to call again with `approval_request_id` -- for
 * `drawing_set_dimension` and `timeline_mould` alike -- and both tools must
 * send `approval_request_id` when given.
 *
 * Mutation: return `fail(e)` in drawing_set_dimension's catch (drop
 * `approvalRequestRefusal`) -> (a1) RED; drop the `approval_request_id`
 * forward in timeline_mould -> (a4) RED.
 *
 *     npm run test:gates:build && node test/approval_request_refusal.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REQUEST_ID = "6f1c2b8e-3d4a-4e5f-9a0b-1c2d3e4f5a6b";
const DRAWING_ID = "0a7e3c1d-2b4f-4a6e-8c9d-0e1f2a3b4c5d";

/** The backend's refusal, as `policy::PolicyDecision::into_result` words it. */
const refusal = (action) => ({
  success: false,
  error_code: "policy_denied",
  error: `${action} by an agent on ... is refused by policy authority.agent_value_needs_human; nothing was changed`,
  retryable: false,
  hint: `A person must approve this change. Approval request ${REQUEST_ID} is waiting for them.`,
  details: {
    gate: "drawing_policy",
    decision: { decision: "deny", policies: ["authority.agent_value_needs_human"], action },
    approval_request: {
      id: REQUEST_ID,
      action,
      state: "pending",
      summary: "diameter Ø6.00 to Ø8.00 on sheet 'Bracket'",
      change: { from: "Ø6.00", to: "Ø8.00", unit: "mm" },
    },
  },
});

/** Bodies the stub received, by path. */
const seen = [];
/** What the change routes answer next: [status, body]. */
let answer = null;

const stub = http.createServer((req, res) => {
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const send = (status, payload) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(payload));
    };
    seen.push({ method: req.method, url: req.url, body: raw ? JSON.parse(raw) : null });
    if (req.method === "POST" && req.url === "/api/timeline/checkpoint") {
      return send(200, { id: `cp-${Date.now()}`, name: "bore to 8 mm", branch: "main" });
    }
    if (req.url === "/api/timeline/mould" || req.url?.startsWith(`/api/drawings/${DRAWING_ID}/dimensions/`)) {
      return send(answer[0], answer[1]);
    }
    // The sheet-effect reads around a sheet edit: a clean sheet.
    if (req.url === `/api/drawings/${DRAWING_ID}/quality`) return send(200, { passed: true, issues: [] });
    send(404, {});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { resetSessionGates } = await import(pathToFileURL(join(HERE, ".build", "gates.js")).href);
const table = buildTable();
const call = (name, args = {}) => table.get(name).handler(args, {});

let passed = 0;
const check = async (label, fn) => {
  resetSessionGates();
  seen.length = 0;
  await fn();
  passed += 1;
  console.log(`  ok - ${label}`);
};

const saysWhatToDo = (r) => {
  assert.equal(r.isError, true);
  const text = r.content[0].text;
  assert.ok(text.includes(REQUEST_ID), `names the request: ${text}`);
  assert.ok(/approve/i.test(text) && text.includes("Roshera app"), `asks the person to approve it in the app: ${text}`);
  assert.ok(text.includes("approval_request_id"), `says how to retry: ${text}`);
  assert.equal(r.structuredContent?.approval_request_id, REQUEST_ID);
  assert.equal(r.structuredContent?.error_code, "policy_denied");
};

const mouldOpen = async () => {
  const cp = await call("timeline_checkpoint", { name: "bore to 8 mm", branch: "main" });
  assert.notEqual(cp.isError, true, `checkpoint must open: ${cp.content?.[0]?.text}`);
};

await check("(a1) drawing_set_dimension's refusal names the request, the app and the retry", async () => {
  answer = [403, refusal("set_dimension")];
  const r = await call("drawing_set_dimension", { drawing_id: DRAWING_ID, dimension_id: "d3", value: 8 });
  saysWhatToDo(r);
});

await check("(a2) drawing_set_dimension sends approval_request_id when given", async () => {
  answer = [200, { success: true, dimension: { id: "d3" }, policy: { decision: "allow" } }];
  const r = await call("drawing_set_dimension", {
    drawing_id: DRAWING_ID,
    dimension_id: "d3",
    value: 8,
    approval_request_id: REQUEST_ID,
  });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  const sent = seen.find((s) => s.method === "POST" && s.url?.includes("/dimensions/"));
  assert.equal(sent?.body?.approval_request_id, REQUEST_ID, JSON.stringify(seen));
});

await check("(a3) timeline_mould's refusal names the request, the app and the retry", async () => {
  await mouldOpen();
  answer = [403, refusal("mould")];
  const r = await call("timeline_mould", { value: 4, target_event_id: "e1", parameter: "radius", branch: "main" });
  saysWhatToDo(r);
});

await check("(a4) timeline_mould sends approval_request_id when given", async () => {
  await mouldOpen();
  answer = [200, { status: "MouldApplied" }];
  const r = await call("timeline_mould", {
    value: 4,
    target_event_id: "e1",
    parameter: "radius",
    branch: "main",
    approval_request_id: REQUEST_ID,
  });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  const sent = seen.find((s) => s.url === "/api/timeline/mould");
  assert.equal(sent?.body?.approval_request_id, REQUEST_ID, JSON.stringify(seen));
});

await check("(a5) any other 403 keeps the ordinary refusal", async () => {
  await mouldOpen();
  answer = [403, { success: false, error_code: "permission_denied", error: "no", retryable: false }];
  const r = await call("timeline_mould", { value: 4, target_event_id: "e1", parameter: "radius", branch: "main" });
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.approval_request_id, undefined);
});

stub.close();
console.log(`approval_request_refusal: ${passed}/5 passed`);

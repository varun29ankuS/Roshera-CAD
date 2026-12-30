/**
 * `revolve` makes a thread where `pitch` and `turns` are given.
 *
 * The server refuses a thread that carries a key saying how a plain revolve is
 * made, so the tool must send only what the caller gave with it, and must go on
 * sending a plain revolve the defaults it always did:
 *
 *   (t1) pitch, turns and hand reach the server, and no plain-revolve default;
 *   (t2) a key the caller did give with them is sent, for the server to refuse;
 *   (t3) a plain revolve is sent as it was, with no thread key;
 *   (t4) the step row says it is a thread, and of what pitch;
 *   (t5) the premise holds: the server's route reads the three keys.
 *
 *     npm run test:gates:build && node test/revolve_thread.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const UUID = "5a5a5a5a-0000-4000-8000-0000000000f2";

let seen = [];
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
    if (req.method === "POST" && url === "/api/geometry/revolve") {
      return send(200, {
        success: true,
        solid_id: 7,
        object: { id: UUID, name: "Thread", objectType: "revolve" },
        stats: { triangle_count: 100 },
      });
    }
    send(404, {});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;
process.env.ROSHERA_MCP_PERCEPTION_TIMEOUT_MS = "500";

const build = (f) => import(pathToFileURL(join(HERE, ".build", f)).href);
const table = (await build("surface.js")).buildTable();
const { STEP_ROW_TOOLS } = await build("step_rows.js");
const call = (name, args) => table.get(name).handler(args, {});

let passed = 0;
const check = async (label, fn) => {
  await fn();
  passed += 1;
  console.log(`  ok - ${label}`);
};

const cp = await call("timeline_checkpoint", {
  name: "sweep the M8 ridge eight and a half turns up the shank",
  branch: "main",
});
assert.notEqual(cp.isError, true, JSON.stringify(cp));

const profile = [[3.2, 0], [4, 0.45], [4, 0.6], [3.2, 1.05]];
const sentFor = async (args) => {
  seen = [];
  const r = await call("revolve", { profile, axis_origin: [0, 0, 0], axis_direction: [0, 0, 1], ...args });
  assert.notEqual(r.isError, true, r.content[0].text);
  return seen.find((s) => s.url === "/api/geometry/revolve").body;
};
const PLAIN = ["angle_deg", "segments", "smooth", "bore_radius", "wall_thickness"];
const THREAD = ["pitch", "turns", "left_handed"];

await check("(t1) a thread is sent with its own keys and no plain default", async () => {
  const body = await sentFor({ pitch: 1.25, turns: 8.5, left_handed: true });
  assert.deepEqual([body.pitch, body.turns, body.left_handed], [1.25, 8.5, true]);
  assert.deepEqual(PLAIN.filter((k) => k in body), []);
});

await check("(t2) what the caller gave with it is sent on", async () => {
  const body = await sentFor({ pitch: 1.25, turns: 8.5, angle_deg: 180 });
  assert.equal(body.angle_deg, 180);
});

await check("(t3) a plain revolve is sent as it was", async () => {
  const body = await sentFor({});
  assert.deepEqual(PLAIN.map((k) => body[k]), [360, 96, false, 0, 0]);
  assert.deepEqual(THREAD.filter((k) => k in body), []);
});

await check("(t4) the step row names the thread", async () => {
  const row = STEP_ROW_TOOLS.revolve({ pitch: 1.25, turns: 8.5 });
  assert.deepEqual([row.title, row.value], ["Sweep thread", "1.25 mm pitch"]);
  assert.equal(STEP_ROW_TOOLS.revolve({}).value, "360°");
});

await check("(t5) the server reads the three keys", async () => {
  const main = readFileSync(
    join(HERE, "..", "..", "roshera-backend", "api-server", "src", "main.rs"),
    "utf8",
  );
  const at = main.indexOf("fn thread_spec(");
  assert.ok(at > 0, "thread_spec is no longer in main.rs");
  const fn = main.slice(at, main.indexOf("\n}\n", main.indexOf("ThreadSpec {", at)));
  for (const key of THREAD) assert.ok(fn.includes(`"${key}"`), key);
});

stub.close();
console.log(`\nrevolve_thread: ${passed} checks passed`);

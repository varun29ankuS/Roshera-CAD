// CADGenBench generation parts, built by an agent over ACP, judged, and mined
// for kernel gaps.
//
// For each part: a fresh Roshera document; the agent (default: the Antigravity
// CLI's ACP server, `agy acp`, on Gemini 4 Neon) gets the drawing as an image
// in its prompt and ONLY the roshera MCP tools -- every other tool call it asks
// permission for (shell, file edits) is refused by this client. When the turn
// ends the part is judged:
//   - the agent's own export exists, and is one solid
//   - CADGenBench's scorer against a REFERENCE build (another team's
//     submission -- not ground truth, which is private): shape + topology,
//     reported as agreement with the reference, never as a benchmark score
//   - the tool calls that failed, refused, or came back UNSOUND: the run's
//     kernel-gap candidates, grouped by a normalised signature.
//
// Usage:
//   node cadgen.mjs --py <python of a CADGenBench checkout> --ref <dir of <id>/output.step>
//        [--only 101,105] [--label pilot] [--model gemini-4-neon] [--thought high]
//        [--timeout-min 45] [--agent agy]
//
// Needs: a release api-server on ROSHERA_URL (default :8081) whose
// ROSHERA_EVAL_IDENTITIES lists this key's user (else the 240/min agent budget
// throttles multi-step programs), a built roshera-mcp/dist, and `agy` signed in.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync, appendFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { api, scopeHeaders, freshEpisodeScope, MCP_ENTRY, BASE, agentEnv } from "./common.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..");
const FIXTURES = join(repo, "roshera-eval", "drawing-bench", "reference");
const SCORE_PY = join(repo, "roshera-eval", "nist-bench", "score.py");

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith("--")) {
      const k = argv[i].slice(2);
      const v = argv[i + 1] && !argv[i + 1].startsWith("--") ? argv[++i] : "true";
      out[k] = v;
    }
  }
  return out;
}
const args = parseArgs(process.argv.slice(2));
const PY = args.py;
const REF = args.ref;
const LABEL = args.label ?? "pilot";
const MODEL = args.model ?? "gemini-4-neon";
const THOUGHT = args.thought ?? "high";
const TIMEOUT_MS = Number(args["timeout-min"] ?? 45) * 60_000;
const ONLY = args.only ? new Set(args.only.split(",")) : null;
const AGY = args.agent && args.agent !== "agy" ? args.agent : join(process.env.LOCALAPPDATA ?? "", "agy", "bin", "agy.exe");
const OUT = resolve(args.out ?? join(here, "..", "runs", "cadgen", LABEL));

if (!PY || !existsSync(PY)) {
  console.error("--py <python of a CADGenBench checkout> is required");
  process.exit(2);
}
if (!REF || !existsSync(REF)) {
  console.error("--ref <folder of reference builds, <id>/output.step> is required");
  process.exit(2);
}
if (!existsSync(AGY)) {
  console.error(`agent binary not found: ${AGY}`);
  process.exit(2);
}

/** The generation fixtures: every reference/<id> with an input.png. */
function fixtures() {
  return readdirSync(FIXTURES)
    .filter((id) => existsSync(join(FIXTURES, id, "input.png")))
    .sort()
    .map((id) => {
      const images = ["input.png", "input2.png"].filter((f) => existsSync(join(FIXTURES, id, f)));
      return { id, images: images.map((f) => join(FIXTURES, id, f)), ref: join(REF, id, "output.step") };
    });
}

const PROMPT = (outFile, nImages) => `Reproduce the geometry as accurately as possible from the attached drawing${nImages > 1 ? "s" : ""}, as a 3D solid, using the roshera tools. You have no file system and no shell: the roshera tools are your only tools.

How to work:
- Read the whole drawing first: every view, section, detail and note.
- Build every feature the drawing defines at its nominal size: outer form, pockets, holes, counterbores, slots, bosses, ribs, fillets and chamfers. Threaded holes can be modelled at their tap drill size.
- Position and orientation do not matter.
- Check your work as you go: look at the part, section it, and measure it against the drawing.
- Do not import any STEP file. Build the part yourself.
- Where the drawing is unclear, make the judgement a designer would and say so at the end. Nobody can answer questions.

When the part is done:
1. Call verify_part on it.
2. Call export_part with format "STEP", objects [] and save_path "${outFile.replace(/\\/g, "/")}". Leave exactly one solid in this document.
3. Finish with a short report: what you built, anything you left out or simplified, every judgement you made, and every kernel problem you hit, with the exact call that failed and its error.`;

/** One ACP session against `agy acp`; resolves when the turn ends. */
async function runAcpTurn({ work, scope, prompt, images, logPath }) {
  mkdirSync(work, { recursive: true });
  const child = spawn(AGY, ["acp"], { cwd: work, env: agentEnv(), stdio: ["pipe", "pipe", "pipe"] });
  const log = (obj) => appendFileSync(logPath, JSON.stringify({ t: Date.now(), ...obj }) + "\n");
  const pending = new Map();
  let nextId = 1;
  let buf = "";
  let stderr = "";
  const stats = { tool_calls: 0, permissions_allowed: 0, permissions_refused: [] };

  const send = (msg) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...msg }) + "\n");
  const call = (method, params, ms = 120_000) =>
    new Promise((res, rej) => {
      const id = nextId++;
      pending.set(id, { res, rej });
      send({ id, method, params });
      setTimeout(() => {
        if (pending.has(id)) {
          pending.delete(id);
          rej(new Error(`${method} timed out after ${ms} ms`));
        }
      }, ms);
    });

  child.stderr.on("data", (d) => (stderr += d));
  child.stdout.on("data", (d) => {
    buf += d;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        log({ nonjson: line.slice(0, 2000) });
        continue;
      }
      if (msg.id !== undefined && msg.method === undefined && pending.has(msg.id)) {
        const p = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) p.rej(Object.assign(new Error(msg.error.message ?? "acp error"), { acp: msg.error }));
        else p.res(msg.result);
        continue;
      }
      log({ in: msg });
      if (msg.method === "session/update") {
        const u = msg.params?.update;
        if (u?.sessionUpdate === "tool_call") stats.tool_calls++;
      } else if (msg.method === "session/request_permission") {
        // Only the roshera MCP tools may run. Everything else is refused.
        const text = JSON.stringify(msg.params?.toolCall ?? {});
        const options = msg.params?.options ?? [];
        const isRoshera = /roshera/i.test(text);
        const pick = options.find((o) => (isRoshera ? /^allow/ : /^reject/).test(o.kind ?? ""));
        if (isRoshera) stats.permissions_allowed++;
        else stats.permissions_refused.push((msg.params?.toolCall?.title ?? "?").slice(0, 160));
        send({
          id: msg.id,
          result: pick ? { outcome: { outcome: "selected", optionId: pick.optionId } } : { outcome: { outcome: "cancelled" } },
        });
      } else if (msg.id !== undefined && msg.method) {
        // Any other client request (fs/*, terminal/*): this client offers none.
        send({ id: msg.id, error: { code: -32601, message: `${msg.method} is not offered by this client` } });
      }
    }
  });

  const exited = new Promise((res) => child.on("close", (code, signal) => res({ code, signal })));
  let outcome;
  try {
    await call("initialize", {
      protocolVersion: 1,
      clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
    });
    const sess = await call("session/new", {
      cwd: work,
      mcpServers: [
        {
          name: "roshera",
          command: "node",
          args: [MCP_ENTRY],
          env: [
            { name: "ROSHERA_URL", value: BASE },
            { name: "ROSHERA_DOCUMENT", value: scope.documentId },
            { name: "ROSHERA_PART", value: scope.partId },
            { name: "ROSHERA_AMBIENT_PERCEPTION", value: "cert" },
          ],
        },
      ],
    });
    const sessionId = sess.sessionId;
    const setOpt = async (configId, value) => {
      try {
        await call("session/set_config_option", { sessionId, configId, value });
        return { configId, value, ok: true };
      } catch (e) {
        return { configId, value, ok: false, error: e.message };
      }
    };
    const config = [await setOpt("model", MODEL), await setOpt("thought_level", THOUGHT)];
    log({ config, available: sess.configOptions?.map((o) => ({ id: o.id, current: o.currentValue })) });
    const content = [{ type: "text", text: prompt }];
    for (const img of images) {
      content.push({ type: "image", mimeType: "image/png", data: readFileSync(img).toString("base64") });
    }
    const timer = new Promise((_, rej) => setTimeout(() => rej(new Error("turn timed out")), TIMEOUT_MS));
    const result = await Promise.race([call("session/prompt", { sessionId, prompt: content }, TIMEOUT_MS + 60_000), timer]);
    outcome = { stopReason: result?.stopReason ?? null, config };
  } catch (e) {
    outcome = { error: e.message, acp: e.acp ?? null };
  }
  child.kill();
  const exit = await exited;
  return { ...outcome, exit, stderr: stderr.slice(-2000), ...stats };
}

/** Tool results from the update log that failed, refused, or came back
 *  UNSOUND, with a signature that strips numbers and ids. */
function gapCandidates(logPath) {
  if (!existsSync(logPath)) return [];
  const calls = new Map();
  const found = [];
  for (const line of readFileSync(logPath, "utf8").split("\n")) {
    if (!line) continue;
    let rec;
    try {
      rec = JSON.parse(line);
    } catch {
      continue;
    }
    const u = rec.in?.params?.update;
    if (!u) continue;
    if (u.sessionUpdate === "tool_call") calls.set(u.toolCallId, { title: u.title, input: u.rawInput });
    if (u.sessionUpdate === "tool_call_update" && (u.status === "failed" || u.status === "completed")) {
      const text = JSON.stringify(u.content ?? u.rawOutput ?? "");
      const bad =
        u.status === "failed" ||
        /"ok":\s*false|UNSOUND|refused|kernel error|kernel_error|unsupported|result_invalid|faceted_arc|Invalid B-Rep|TANGENTIAL|not valid for extrusion/i.test(text);
      if (!bad) continue;
      const call = calls.get(u.toolCallId) ?? {};
      const msg = (text.match(/(kernel error: [^"\\]{0,240}|UNSOUND[^"\\]{0,200}|refused[^"\\]{0,200}|error[^"\\]{0,200})/i) ?? [text.slice(0, 240)])[0];
      const signature = `${(call.title ?? "?").replace(/[^a-z_]/gi, "").slice(0, 40)} | ${msg
        .replace(/[0-9a-f]{8}-[0-9a-f-]{27,}/gi, "<id>")
        .replace(/\d+(\.\d+)?(e-?\d+)?/g, "<n>")
        .slice(0, 200)}`;
      found.push({ tool: call.title ?? null, input: call.input ?? null, message: msg, signature });
    }
  }
  return found;
}

/** Whether the agent actually CALLED a tool whose name matches `re` -- from
 *  the tool_call updates' titles and raw inputs (an `invoke` names its tool
 *  in `name`), never from text the agent merely read (a tool catalogue lists
 *  import_step without anyone calling it). */
function calledTool(logPath, re) {
  if (!existsSync(logPath)) return false;
  for (const line of readFileSync(logPath, "utf8").split("\n")) {
    if (!line) continue;
    let rec;
    try {
      rec = JSON.parse(line);
    } catch {
      continue;
    }
    const u = rec.in?.params?.update;
    if (u?.sessionUpdate !== "tool_call") continue;
    if (re.test(u.title ?? "") || re.test(String(u.rawInput?.name ?? ""))) return true;
  }
  return false;
}

function python(script, scriptArgs) {
  const r = spawnSync(PY, ["-I", script, ...scriptArgs], { encoding: "utf8", maxBuffer: 64 << 20 });
  const last = (r.stdout ?? "").trim().split("\n").pop() ?? "";
  try {
    return { ok: r.status === 0, json: JSON.parse(last) };
  } catch {
    return { ok: false, stderr: `${(r.stderr ?? "").slice(-1500)}\n${last}` };
  }
}

async function episode(fx) {
  const folder = join(OUT, fx.id);
  mkdirSync(folder, { recursive: true });
  const scope = await freshEpisodeScope(`cadgen:${LABEL}:${fx.id}`);
  if (scope.error) return { part: fx.id, outcome: "SETUP_FAILED", detail: scope.error };
  const outFile = join(folder, "output.step");
  const logPath = join(folder, "acp.jsonl");
  const started = Date.now();
  const turn = await runAcpTurn({
    work: join(folder, "work"),
    scope,
    prompt: PROMPT(outFile, fx.images.length),
    images: fx.images,
    logPath,
  });
  const seconds = Math.round((Date.now() - started) / 1000);
  const parts = await api("GET", "/api/agent/parts", undefined, scopeHeaders(scope));
  const solids = Array.isArray(parts.json) ? parts.json.length : (parts.json?.parts ?? []).length;
  const gaps = gapCandidates(logPath);
  const imported = calledTool(logPath, /import_step/);
  const record = {
    part: fx.id,
    model: `${MODEL}/${THOUGHT}`,
    seconds,
    turn,
    solids_left: solids,
    disqualified: imported,
    document: scope.documentId,
    gap_candidates: gaps.length,
  };
  writeFileSync(join(folder, "gaps.json"), JSON.stringify(gaps, null, 2));
  if (!existsSync(outFile)) return { ...record, outcome: "no_export" };
  if (!existsSync(fx.ref)) return { ...record, outcome: "exported_no_reference" };
  const score = python(SCORE_PY, [outFile, fx.ref, join(folder, "score")]);
  if (!score.ok) return { ...record, outcome: "SCORER_FAILED", detail: score.stderr };
  return { ...record, outcome: score.json.status, agreement: score.json };
}

mkdirSync(OUT, { recursive: true });
const results = [];
for (const fx of fixtures()) {
  if (ONLY && !ONLY.has(fx.id)) continue;
  process.stdout.write(`[cadgen] ${fx.id} ... `);
  const r = await episode(fx);
  results.push(r);
  writeFileSync(join(OUT, "results.json"), JSON.stringify(results, null, 2));
  const a = r.agreement ?? {};
  process.stdout.write(
    `${r.outcome} valid=${a.valid ?? "-"} shape=${a.shape ?? "-"} topo=${a.topology ?? "-"} ` +
      `(${r.seconds ?? "-"} s, ${r.turn?.tool_calls ?? "-"} calls, ${r.gap_candidates ?? "-"} gap candidates` +
      `${r.turn?.error ? `, ERROR ${r.turn.error}` : ""}${r.disqualified ? ", DISQUALIFIED: imported a STEP" : ""})\n`,
  );
}

// One gap list for the whole run, grouped by signature.
const bySig = new Map();
for (const r of results) {
  const gp = join(OUT, r.part, "gaps.json");
  if (!existsSync(gp)) continue;
  for (const g of JSON.parse(readFileSync(gp, "utf8"))) {
    const e = bySig.get(g.signature) ?? { signature: g.signature, hits: 0, parts: new Set(), example: g };
    e.hits++;
    e.parts.add(r.part);
    bySig.set(g.signature, e);
  }
}
const gapList = [...bySig.values()]
  .map((e) => ({ ...e, parts: [...e.parts] }))
  .sort((a, b) => b.parts.length - a.parts.length || b.hits - a.hits);
writeFileSync(join(OUT, "gaps.json"), JSON.stringify(gapList, null, 2));
console.log(`[cadgen] ${LABEL}: ${results.length} parts, ${gapList.length} distinct gap signatures -> ${OUT}`);

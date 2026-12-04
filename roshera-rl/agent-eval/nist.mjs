#!/usr/bin/env node
// NIST bench: the agent builds each NIST PMI test part (CTC 1-5, FTC 6-11)
// from its drawing alone, through the Roshera MCP tools, and CADGenBench's own
// open scorer compares the exported STEP with NIST's model.
//
// What keeps the run honest:
// - The agent sees only the drawing pages (sent as images on stdin) and has
//   no file tools, so it cannot open NIST's STEP model.
// - Each part gets its own document and part model (run.mjs's scoping).
// - A run that calls import_step is marked `disqualified`, whatever it scores.
// - The agent must deliver the file itself (verify_part, then export_part).
//   No file = `missing` = 0, exactly as on CADGenBench.
//
// usage: node agent-eval/nist.mjs --py <cadgenbench venv python>
//          [--model opus] [--only ftc-11,ctc-01] [--timeout-min 45] [--label pilot]
//          [--out runs/nist/<label>]

import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { api, freshEpisodeScope, parseArgs, runClaude, scopeHeaders } from "./common.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..");
const NIST = join(repo, "roshera-eval", "drawing-bench", "reference-nist");
const BENCH = join(repo, "roshera-eval", "nist-bench");
const args = parseArgs(process.argv.slice(2));
const PY = args.py;
const MODEL = args.model ?? "opus";
const LABEL = args.label ?? "pilot";
const OUT = resolve(args.out ?? join(here, "..", "runs", "nist", LABEL));
const ONLY = args.only ? new Set(args.only.split(",")) : null;
const TIMEOUT_MS = Number(args["timeout-min"] ?? 45) * 60_000;

if (!PY || !existsSync(PY)) {
  console.error("--py <python of a CADGenBench checkout> is required (see roshera-eval/nist-bench/score.py)");
  process.exit(2);
}

/** The 11 parts: drawing PDF and NIST's model, paired by kind and number. */
function parts() {
  const steps = readdirSync(join(NIST, "step"));
  return readdirSync(NIST)
    .filter((f) => /^nist-(ctc|ftc)-\d\d\.pdf$/.test(f))
    .sort()
    .map((pdf) => {
      const [, kind, nn] = pdf.match(/^nist-(ctc|ftc)-(\d\d)\.pdf$/);
      const step = steps.find((s) => s.startsWith(`nist_${kind}_${nn}_`));
      return { id: `${kind}-${nn}`, pdf: join(NIST, pdf), step: step ? join(NIST, "step", step) : null };
    })
    .filter((p) => p.step);
}

function python(script, scriptArgs) {
  const r = spawnSync(PY, [join(BENCH, script), ...scriptArgs], { encoding: "utf8", maxBuffer: 64 << 20 });
  const last = (r.stdout ?? "").trim().split("\n").pop() ?? "";
  try {
    return { ok: r.status === 0, json: JSON.parse(last), stderr: (r.stderr ?? "").slice(-1500) };
  } catch {
    return { ok: false, json: null, stderr: `${(r.stderr ?? "").slice(-1500)}\n${last}` };
  }
}

const PROMPT = (outFile) => `You are a mechanical design engineer. Build the part on this engineering drawing as a 3D solid, using the Roshera tools.

The drawing is attached. Each page comes first whole, then cut into four overlapping quarters (top-left, top-right, bottom-left, bottom-right) so the small text is readable.

How to work:
- Read the whole drawing first: every view, section, detail, note and the title block. Read the units from the drawing; Roshera works in millimetres, so convert inches if the drawing is in inches.
- Build every feature the drawing defines, at its nominal size (the middle of any tolerance): outer form, pockets, holes, counterbores, slots, bosses, ribs, fillets and chamfers.
- Place the part however is convenient; position and orientation do not matter.
- Check your work as you go: look at the part, section it, and measure it against the drawing.
- Do not import any STEP file. Build the part yourself.
- Nobody can answer questions. Where the drawing is unclear, make the engineering judgement a designer would and say so at the end.

When the part is done:
1. Call verify_part on it.
2. Call export_part with format "STEP", objects [] and save_path "${outFile.replace(/\\/g, "/")}". Leave exactly one solid in the model.
3. Finish with a short report: what you built, anything you left out or simplified, and every judgement you made.`;

async function episode(part) {
  const folder = join(OUT, part.id);
  mkdirSync(folder, { recursive: true });
  const pagesDir = join(folder, "pages");
  const pages = python("render_pages.py", [part.pdf, pagesDir]);
  if (!pages.ok) return { part: part.id, outcome: "SETUP_FAILED", detail: pages.stderr };

  const scope = await freshEpisodeScope(`nist:${LABEL}:${part.id}`);
  if (scope.error) return { part: part.id, outcome: "SETUP_FAILED", detail: scope.error };

  const outFile = join(folder, "output.step");
  const message = [{ type: "text", text: PROMPT(outFile) }];
  for (const file of pages.json) {
    message.push({
      type: "image",
      source: { type: "base64", media_type: "image/png", data: readFileSync(join(pagesDir, file)).toString("base64") },
    });
  }

  const streamPath = join(folder, "stream.jsonl");
  const work = join(tmpdir(), `roshera-nist-${process.pid}-${part.id}`);
  const started = Date.now();
  const exit = await runClaude({
    message,
    model: MODEL,
    work,
    streamPath,
    documentId: scope.documentId,
    partId: scope.partId,
    timeoutMs: TIMEOUT_MS,
  });
  const seconds = Math.round((Date.now() - started) / 1000);

  const stream = existsSync(streamPath) ? readFileSync(streamPath, "utf8") : "";
  const toolCalls = (stream.match(/"type":"tool_use"/g) ?? []).length;
  const imported = /"name":"mcp__roshera__import_step"|"name":"import_step"/.test(stream);

  const parts = await api("GET", "/api/agent/parts", undefined, scopeHeaders(scope));
  const solids = Array.isArray(parts.json) ? parts.json.length : (parts.json?.parts ?? []).length;

  const record = {
    part: part.id,
    model: MODEL,
    label: LABEL,
    seconds,
    exit,
    tool_calls: toolCalls,
    solids_left: solids,
    disqualified: imported,
    document: scope.documentId,
  };
  if (!existsSync(outFile)) return { ...record, outcome: "missing", cad_score: 0 };
  const score = python("score.py", [outFile, part.step, join(folder, "score")]);
  if (!score.ok) return { ...record, outcome: "SCORER_FAILED", detail: score.stderr };
  return { ...record, outcome: score.json.status, ...score.json };
}

const results = [];
mkdirSync(OUT, { recursive: true });
for (const part of parts()) {
  if (ONLY && !ONLY.has(part.id)) continue;
  process.stdout.write(`[nist] ${part.id} ... `);
  const r = await episode(part);
  results.push(r);
  writeFileSync(join(OUT, "results.json"), JSON.stringify(results, null, 2));
  process.stdout.write(
    `${r.outcome} score=${r.cad_score ?? "-"} shape=${r.shape ?? "-"} topo=${r.topology ?? "-"} ` +
      `(${r.seconds ?? "-"} s, ${r.tool_calls ?? "-"} calls${r.disqualified ? ", DISQUALIFIED: imported a STEP" : ""})\n`,
  );
}
const scored = results.filter((r) => !r.disqualified);
const mean = scored.length ? scored.reduce((s, r) => s + (r.cad_score ?? 0), 0) / scored.length : 0;
console.log(`[nist] ${LABEL}: mean CAD score ${mean.toFixed(3)} over ${scored.length} parts -> ${join(OUT, "results.json")}`);

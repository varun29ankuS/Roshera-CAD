/**
 * STEP ROWS WRITTEN AT THE DISPATCH POINT -- one Blackboard row per operation
 * the server runs (Blackboard round B2, 2026-12-21).
 *
 * Varun 12-21: the board should show "each line of work that is executed
 * ...with limited text". B1 gave the board a ```roshera:step``` row (op icon,
 * a short title, ONE value, a status), but a row existed only when the agent
 * remembered to write it. Here the tool table's dispatch wrapper
 * (registry.ts `ToolTable.add`) writes it from the operation's OWN result, on
 * every call path: a direct call, `invoke`, and each step of a `cad_program`.
 *
 * WHICH TOOLS ARE OPERATIONS (`STEP_ROW_TOOLS`): the calls that make or change
 * the part's geometry, or move it in or out of the document --
 *   create_box / _cylinder / _sphere / _cone, revolve, nurbs_loft,
 *   sketch_extrude, psketch_extrude, psketch_revolve, boolean, boolean_many,
 *   fillet_edges, chamfer_edges, shell, drill_pattern, transform,
 *   import_step, export_part, delete_part, clear_parts, timeline_undo,
 *   timeline_redo.
 * Not operations, so no row:
 *   - reads (list_parts, measure, render, verify_part, find_tool, kb_*, ...):
 *     they change nothing;
 *   - the calls that BUILD a sketch (psketch_begin, entities, constraints,
 *     solve, sketch-level edits): one profile can take dozens, and the sketch
 *     shows as the row of the extrude or revolve that uses it;
 *   - drawing and GD&T authoring: their result is a card of its own (sheet,
 *     feature control frame), and a row beside it would say it twice;
 *   - notebook, label, checkpoint, naming and colour calls; assembly tools
 *     (served by the backend, not modelling verbs yet);
 *   - the composite tools (cad_program, invoke, workbench): their inner
 *     operations write their own rows, so the composite writes none.
 *
 * THE ROW, BY CONSTRUCTION: the op icon key, a title made from fixed words
 * (never a name the agent typed, so it cannot run long), ONE value from the
 * result -- or from the arguments the operation ran with when the result does
 * not repeat them -- and the status:
 *   done      the operation completed and its verdict is SOUND (or it has none
 *             to give, like an export); a tick is earned, never the fallback;
 *   unchecked it completed and its result carries no verdict (NO VERDICT, a
 *             perception that timed out or was off);
 *   unsure    it completed sound but deviates: not the size asked for
 *             (FIDELITY ✗), or edges it skipped;
 *   failed    an error (network, timeout, a halt part-way), a result that says
 *             ok:false, or one that is UNSOUND (kept with acknowledge_unsound);
 *   refused   a typed refusal: the kernel's, the server's or a gate's; its
 *             reason in one line, the full reason, code and hint behind the
 *             row's arrow. This row IS the refusal on the board: the agent
 *             forwards no refusal card for an operation (roshera-agent-policy).
 * A value that would take the row past 48 characters is left out, never cut.
 * The timeline step number is carried when the result has one (`sequence`).
 *
 * A PROGRAM'S ROWS are collected while it runs and written as ONE line when it
 * returns (one write instead of N, and the rows can say what the rollback
 * did). A complete atomic rollback leaves the document as before, so the rows
 * of the steps it undid are replaced by one "Undo ×N steps" row naming them in
 * its detail; an incomplete one marks them `unsure` and adds a failed
 * "Rollback incomplete" row. A step its rollback reached is never ticked done.
 *
 * FAILURE ISOLATION: the call returns its result untouched and at once. The
 * row is built and written on one write chain that no call awaits: writes run
 * one after another (rows keep their order among themselves), each bounded by
 * the short perception budget, and any error on the chain is swallowed. So a
 * board that is down, erroring or hanging never fails, alters or slows a call.
 * The trade-off: a row is not awaited before the agent's NEXT line, so their
 * order rests on the agent's turn taking longer than a localhost write -- in
 * practice always. The write does not go through `api()`, whose mutation
 * hooks (image-cache invalidation, the last-mutated part id) a notebook line
 * must not trip.
 */

import { AsyncLocalStorage } from "node:async_hooks";
import { BASE, PERCEPTION_TIMEOUT_MS, scopeHeaders, statedSoundness } from "./core.js";
import {
  buildStepFence,
  stepRefusal,
  STEP_REASON_MAX,
  STEP_TITLE_MAX,
  type StepRow,
} from "./tools/blackboard.js";

/** A row ready to write: the fence's fields and its detail (behind the arrow). */
export interface BuiltRow extends StepRow {
  detail?: string;
}

type Head = { op: string; title: string; value?: string | null };
type Spec = (args: any, data: any) => Head | null;

const chars = (s: string) => [...s].length;

/** A number as an engineer reads it: at most 3 decimals, no trailing zeros. */
function num(n: unknown): string | null {
  if (typeof n !== "number" || !Number.isFinite(n)) return null;
  const r = Math.round(n * 1000) / 1000;
  return String(Object.is(r, -0) ? 0 : r);
}

const abs = (n: unknown) => (typeof n === "number" ? Math.abs(n) : n);
const twice = (n: unknown) => (typeof n === "number" ? 2 * n : n);
const count = (v: unknown) => (Array.isArray(v) ? v.length : null);

/** "120 × 80 × 16" from a [x, y, z] size, or null. */
function size(dims: unknown): string | null {
  if (!Array.isArray(dims) || dims.length !== 3) return null;
  const parts = dims.map(num);
  return parts.every((p) => p !== null) ? parts.join(" × ") : null;
}

const resultSize = (data: any) => size(data?.placement?.dimensions_world);
const join = (...xs: (string | null)[]) => (xs.every((x) => x !== null) ? xs.join("") : null);
const plural = (n: number, one: string) => `${n} ${n === 1 ? one : `${one}s`}`;

const BOOLEAN_OP: Record<string, [string, string]> = {
  union: ["union", "Union"],
  difference: ["subtract", "Subtract"],
  intersection: ["intersect", "Intersect"],
};

/** Every operation that writes a row, and how its row reads. */
export const STEP_ROW_TOOLS: Readonly<Record<string, Spec>> = {
  create_box: (a, d) => ({
    op: "box",
    title: "Box",
    value: resultSize(d) ?? size([a?.width, a?.depth, abs(a?.height)]),
  }),
  create_cylinder: (a) => ({
    op: "cylinder",
    title: "Cylinder",
    value: join("Ø", num(twice(a?.radius)), " × ", num(abs(a?.height))),
  }),
  create_sphere: (a) => ({ op: "sphere", title: "Sphere", value: join("Ø", num(twice(a?.radius))) }),
  create_cone: (a) => ({
    op: "cone",
    title: "Cone",
    value: join("Ø", num(twice(a?.base_radius)), " × ", num(a?.height)),
  }),
  revolve: (a) =>
    a?.pitch !== undefined
      ? { op: "revolve", title: "Sweep thread", value: join(num(a.pitch), " mm pitch") }
      : { op: "revolve", title: "Revolve profile", value: join(num(a?.angle_deg ?? 360), "°") },
  nurbs_loft: (a) => {
    const n = count(a?.sections);
    return { op: "other", title: "Loft", value: n === null ? null : plural(n, "section") };
  },
  height_field: (a) => ({
    op: "other",
    title: "Height field",
    value: join(num(a?.size?.[0]), " × ", num(a?.size?.[1]), " mm"),
  }),
  scaled_loft: (a) => ({ op: "other", title: "Scaled loft", value: join(num(a?.height), " mm") }),
  path_sweep: (a) => {
    const n = count(a?.path?.control_points);
    return { op: "other", title: "Sweep along a path", value: n === null ? null : plural(n, "path point") };
  },
  sketch_extrude: (a) => ({ op: "extrude", title: "Extrude sketch", value: join(num(abs(a?.distance)), " mm") }),
  psketch_extrude: (a) => ({ op: "extrude", title: "Extrude sketch", value: join(num(abs(a?.distance)), " mm") }),
  psketch_revolve: (a) => {
    const deg =
      typeof a?.angle_deg === "number"
        ? a.angle_deg
        : typeof a?.angle === "number"
          ? (a.angle * 180) / Math.PI
          : 360;
    return { op: "revolve", title: "Revolve sketch", value: join(num(deg), "°") };
  },
  boolean: (a, d) => {
    const [op, verb] = BOOLEAN_OP[a?.op] ?? ["other", "Boolean"];
    return { op, title: verb, value: resultSize(d) };
  },
  boolean_many: (a, d) => {
    const [op, verb] = BOOLEAN_OP[a?.op] ?? ["other", "Boolean"];
    const n = count(a?.tools) ?? count(a?.tool_part_ids);
    return { op, title: n === null ? verb : `${verb} ×${n}`, value: resultSize(d) };
  },
  fillet_edges: (a, d) => {
    const n = count(d?.filleted_edges) ?? count(a?.edge_ids);
    const size = join("R", num(a?.radius)) ?? join("reach ", num(a?.reach));
    if (count(a?.faces) !== null) {
      return { op: "fillet", title: size === null ? "Full round" : "Fillet between faces", value: size };
    }
    return { op: "fillet", title: n === null ? "Fillet all edges" : `Fillet ${plural(n, "edge")}`, value: size };
  },
  chamfer_edges: (a, d) => {
    const n = count(d?.chamfered_edges) ?? count(a?.edge_ids);
    const own = Array.isArray(a?.distances) ? a.distances.map(num) : [];
    const each = own.length > 0 && own.every((v: string | null) => v !== null) ? `C${own.join(" / ")}` : null;
    return { op: "chamfer", title: n === null ? "Chamfer all edges" : `Chamfer ${plural(n, "edge")}`, value: join("C", num(a?.distance)) ?? each };
  },
  extrude_face: (a) => ({
    op: "extrude",
    title: a?.distance < 0 ? "Push face in" : "Pull face out",
    value: join(num(abs(a?.distance)), " mm"),
  }),
  shell: (a) => ({ op: "shell", title: "Shell", value: join("wall ", num(abs(a?.thickness))) }),
  drill_pattern: (a, d) => {
    const n = typeof d?.holes === "number" ? d.holes : typeof a?.count === "number" ? a.count : null;
    return { op: "hole", title: n === null ? "Hole" : `Hole ×${n}`, value: join("Ø", num(twice(a?.hole_r))) };
  },
  transform: (a, d) => {
    const id = num(d?.part_id ?? a?.part_id);
    const what = id === null ? "part" : `part ${id}`;
    if (a?.rotation && typeof a.rotation === "object") {
      return { op: "move", title: `Rotate ${what}`, value: join(num(a.rotation.angle_deg), "°") };
    }
    const t = Array.isArray(a?.translation) ? a.translation.map(num) : [];
    return { op: "move", title: `Move ${what}`, value: t.length === 3 && t.every((x: string | null) => x !== null) ? `Δ ${t.join(", ")}` : null };
  },
  import_step: (_a, d) => {
    const n = count(d?.imported);
    return { op: "import", title: "Import STEP", value: n === null ? null : plural(n, "part") };
  },
  export_part: (a, d) => {
    const n = d?.parts_exported;
    const format = typeof a?.format === "string" && /^[A-Z]{1,4}$/.test(a.format) ? a.format : "file";
    return {
      op: "export",
      title: `Export ${format}`,
      value: n === "all" ? "all parts" : typeof n === "number" ? plural(n, "part") : null,
    };
  },
  delete_part: (a) => {
    const id = num(a?.part_id);
    return { op: "other", title: id === null ? "Delete part" : `Delete part ${id}`, value: null };
  },
  clear_parts: () => ({ op: "other", title: "Clear all parts", value: null }),
  timeline_undo: () => ({ op: "other", title: "Undo", value: null }),
  timeline_redo: () => ({ op: "other", title: "Redo", value: null }),
};

/** Operations that remove parts: their row names no part. */
const REMOVALS: ReadonlySet<string> = new Set(["delete_part", "clear_parts"]);

// ─── Reading a result ───────────────────────────────────────────────────────

/** The result's typed payload: structuredContent, else its first JSON text block. */
function payloadOf(result: any): any {
  if (result?.structuredContent && typeof result.structuredContent === "object") return result.structuredContent;
  const first = Array.isArray(result?.content)
    ? result.content.find((c: any) => c?.type === "text" && typeof c.text === "string")
    : undefined;
  if (!first) return null;
  try {
    const v = JSON.parse(first.text);
    return v && typeof v === "object" ? v : null;
  } catch {
    return null;
  }
}

function firstText(result: any): string {
  const first = Array.isArray(result?.content)
    ? result.content.find((c: any) => c?.type === "text" && typeof c.text === "string")
    : undefined;
  return first ? String(first.text) : "";
}

/**
 * The refusal's sentence as the server wrote it. `fail()` carries the HTTP
 * line ("POST /api/... → 422: {body}") as `reason`; the catalog body's own
 * `error` is the sentence, so it is read out of it.
 */
function proseOf(text: string): string {
  const http = /^(?:GET|POST|PATCH|DELETE) \S+ → \d+: ([\s\S]*)$/.exec(text.trim());
  if (http) {
    try {
      const body = JSON.parse(http[1]);
      const said = body?.error ?? body?.message ?? body?.reason;
      if (typeof said === "string" && said.trim().length > 0) return said.trim();
    } catch {
      // a plain-text body: the text itself is the sentence
    }
    return http[1].trim();
  }
  return text.trim();
}

/** One line of at most STEP_REASON_MAX characters, cut at a word with "…". */
export function oneLine(text: string): string | undefined {
  const line = text.split("\n").map((l) => l.trim()).find((l) => l.length > 0);
  if (!line) return undefined;
  const flat = line.replace(/\s+/g, " ");
  if (chars(flat) <= STEP_REASON_MAX) return flat;
  const cut = [...flat].slice(0, STEP_REASON_MAX - 1).join("");
  const space = cut.lastIndexOf(" ");
  return `${(space > STEP_REASON_MAX / 2 ? cut.slice(0, space) : cut).trimEnd()}…`;
}

interface Outcome {
  status: StepRow["status"];
  reason?: string;
  detail?: string;
}

function outcomeOf(result: any, gateRefused: boolean): Outcome {
  const data = payloadOf(result);
  if (gateRefused || result?.isError === true) {
    const text = firstText(result);
    const refusedField = data?.refused;
    const sentence =
      [data?.reason, data?.error, data?.message, refusedField?.reason, data?.halted].find(
        (s): s is string => typeof s === "string" && s.trim().length > 0,
      ) ?? text.replace(/^ERROR:\s*/, "").split(/\nHINT:/)[0];
    const prose = proseOf(sentence);
    const halted = typeof data?.halted === "string";
    // A server error (5xx) is a crash, not the kernel declining, even when
    // its body carries a catalogue error_code.
    const serverFault = !gateRefused && /→ 5\d\d:/.test(`${sentence}\n${text}`);
    const typed =
      !serverFault &&
      (gateRefused ||
      refusedField === true ||
      (refusedField !== null && typeof refusedField === "object") ||
      typeof data?.error_code === "string" ||
        (data === null && /\bREFUSED\b/.test(text)));
    const hint =
      typeof data?.hint === "string"
        ? data.hint
        : /\nHINT: ([\s\S]*)$/.exec(text)?.[1]?.trim();
    const code = typeof data?.error_code === "string" ? data.error_code : undefined;
    const reason = oneLine(prose);
    const detailParts = [
      reason !== prose ? prose : null,
      code ? `Code: \`${code}\`` : null,
      hint ? `Hint: ${hint}` : null,
    ].filter((p): p is string => p !== null && p.length > 0);
    return {
      status: typed && !halted ? "refused" : "failed",
      ...(reason ? { reason } : {}),
      ...(detailParts.length ? { detail: detailParts.join("\n") } : {}),
    };
  }
  // Completed. A tick is earned, never the fallback: a result that says it
  // did not succeed fails; with a verdict, only SOUND ticks; with none to
  // give (an export, a delete, an undo) the completed call is done.
  if (data?.ok === false || data?.success === false) {
    const said = [data?.note, data?.message, data?.error].find(
      (s): s is string => typeof s === "string" && s.trim().length > 0,
    );
    return { status: "failed", reason: oneLine(said ?? "The operation reported that it did not succeed.") };
  }
  const verdict = verdictOf(data);
  if (verdict.status !== "done") return verdict;
  const skipped = count(data?.skipped_edges);
  if (skipped !== null && skipped > 0) {
    return { status: "unsure", reason: `${plural(skipped, "edge")} could not be rounded and ${skipped === 1 ? "was" : "were"} skipped.` };
  }
  return verdict;
}

const NO_VERDICT_REASON = "No verdict on the result yet.";

/** What the result's perception says, as a row status. */
function verdictOf(data: any): Outcome {
  if (data === null || typeof data !== "object" || !("perception" in data)) return { status: "done" };
  const p = data.perception;
  if (typeof p === "string") {
    const head = p.split("\n")[0];
    if (/UNSOUND ✗/.test(head)) {
      return { status: "failed", reason: oneLine(`The result is unsound: ${head.replace(/^.*UNSOUND ✗\s*/, "")}`) };
    }
    if (/SOUND ✓/.test(head)) {
      const fidelity = /FIDELITY ✗ ([^|]*)\|/.exec(head);
      if (fidelity) return { status: "unsure", reason: oneLine(`Not the size asked for: ${fidelity[1].trim()}`) };
      return { status: "done" };
    }
    return { status: "unchecked", reason: NO_VERDICT_REASON };
  }
  if (p && typeof p === "object") {
    const sound = statedSoundness(p);
    if (sound === true) return { status: "done" };
    if (sound === false) return { status: "failed", reason: "The result is unsound." };
  }
  return { status: "unchecked", reason: NO_VERDICT_REASON };
}

/**
 * The row an operation's call writes, or `null` for a tool that is not an
 * operation (or a call of it that only read, like gdt_datum's list form).
 * Always passes `stepRefusal`: the title is fixed words, and a value that
 * would not fit is left out.
 */
export function stepRowFor(tool: string, args: any, result: any, gateRefused = false): BuiltRow | null {
  const spec = STEP_ROW_TOOLS[tool];
  if (!spec) return null;
  const data = payloadOf(result);
  const head = spec(args ?? {}, data);
  if (!head) return null;
  const outcome = outcomeOf(result, gateRefused);
  let value = head.value ?? undefined;
  if (value !== undefined && chars(head.title) + 1 + chars(value) > STEP_TITLE_MAX) value = undefined;
  const row: BuiltRow = { op: head.op, title: head.title, status: outcome.status };
  if (value !== undefined) row.value = value;
  if (outcome.reason !== undefined) row.reason = outcome.reason;
  if (outcome.detail !== undefined) row.detail = outcome.detail;
  if (typeof data?.sequence === "number" && Number.isInteger(data.sequence) && data.sequence >= 0) {
    row.sequence = data.sequence;
  }
  // The part the step left behind; a removal leaves none (the board reads a
  // row's part as the part the work ended on).
  const partId = REMOVALS.has(tool)
    ? undefined
    : (data?.part_id ?? (outcome.status === "refused" ? undefined : args?.part_id));
  if (typeof partId === "number" && Number.isInteger(partId)) row.part_id = partId;
  // Constructed to fit; if a rule above is ever broken, write the bare
  // operation rather than lose the row.
  if (stepRefusal(row) !== null) {
    return { op: head.op, title: "Step", status: outcome.status };
  }
  return row;
}

// ─── A program's rows ───────────────────────────────────────────────────────

/** One dispatched call, kept until its row is built (on the write chain). */
interface LoggedCall {
  tool: string;
  args: unknown;
  result: unknown;
  gateRefused: boolean;
}

/** The calls of the program being run in this async context, when one is. */
const programCalls = new AsyncLocalStorage<LoggedCall[]>();

/** Ops whose effect a rollback does not reach (an exported file stays on disk). */
const KEPT_BY_ROLLBACK: ReadonlySet<string> = new Set(["export"]);

/**
 * A program's rows as the board should show them, given what the program
 * returned: unchanged when every step stands (all done, or a non-atomic stop
 * whose prefix stays live); the undone steps folded into one "Undo ×N steps"
 * row after a complete rollback; marked unsure, plus a failed "Rollback
 * incomplete" row, when the rollback did not finish or the program threw.
 * A row whose effect a rollback does not reach (an export) keeps its status.
 */
export function settleProgramRows(rows: readonly BuiltRow[], result: any): BuiltRow[] {
  const data = result === null ? null : payloadOf(result);
  const rollback = data?.rollback;
  const threw = result === null;
  if (!threw && (rollback === undefined || rollback === null)) return [...rows];
  const ran = rows.filter(
    (r) => (r.status === "done" || r.status === "unchecked" || r.status === "unsure") && !KEPT_BY_ROLLBACK.has(r.op),
  );
  if (ran.length === 0) return [...rows];
  if (!threw && rollback.complete === true) {
    const kept = rows.filter((r) => !ran.includes(r));
    const undo: BuiltRow = {
      op: "other",
      title: `Undo ×${ran.length} ${ran.length === 1 ? "step" : "steps"}`,
      status: "done",
      reason: "The program stopped, so its steps were undone; the part is as it was.",
      detail: ran.map((r) => `${r.title}${r.value ? ` ${r.value}` : ""}`).join("\n"),
    };
    return [...kept, undo];
  }
  const why = threw
    ? "the program stopped with an error"
    : typeof rollback.reason === "string" && rollback.reason.length > 0
      ? rollback.reason
      : "not every step could be undone";
  const marked = rows.map((r) =>
    ran.includes(r)
      ? { ...r, status: "unsure" as const, reason: "The rollback did not finish: this step may still be in the part." }
      : r,
  );
  const reason = oneLine(why);
  const incomplete: BuiltRow = {
    op: "other",
    title: "Rollback incomplete",
    status: "failed",
    ...(reason ? { reason } : {}),
    detail: why,
  };
  return [...marked, incomplete];
}

/** The rows of logged calls, in order (calls that are not operations give none). */
function rowsOf(calls: readonly LoggedCall[]): BuiltRow[] {
  return calls
    .map((c) => stepRowFor(c.tool, c.args, c.result, c.gateRefused))
    .filter((r): r is BuiltRow => r !== null);
}

/**
 * Run a program with its steps' calls collected instead of written; when it
 * returns (or throws) its rows go to the board as ONE line, settled against
 * what the program returned. The program's own result is returned untouched.
 */
export async function runProgramCollectingRows<T>(run: () => Promise<T>): Promise<T> {
  const calls: LoggedCall[] = [];
  let result: T;
  try {
    result = await programCalls.run(calls, run);
  } catch (e) {
    if (calls.length > 0) enqueue(() => settleProgramRows(rowsOf(calls), null));
    throw e;
  }
  if (calls.length > 0) enqueue(() => settleProgramRows(rowsOf(calls), result));
  return result;
}

/** The composite tools whose own call writes no row (their steps do). */
export const PROGRAM_TOOLS: ReadonlySet<string> = new Set(["cad_program"]);

// ─── Writing ────────────────────────────────────────────────────────────────

/**
 * The board writes, one after another so rows keep their order, and never
 * awaited by a tool call. Building a row and writing it both happen on this
 * chain, so nothing about the board can throw into, fail or slow the call
 * that logged it. The ONE guard is the `.catch` in `enqueue`.
 */
let writes: Promise<void> = Promise.resolve();

function enqueue(build: () => readonly BuiltRow[]): void {
  writes = writes.then(() => postRows(build())).catch(() => {
    // The board is a record of the work, never a condition of it.
  });
}

/** Resolves once every row logged so far has been written or given up on. */
export function stepRowsFlushed(): Promise<void> {
  return writes;
}

/** Write rows as one notebook line, bounded by the perception budget. */
async function postRows(rows: readonly BuiltRow[]): Promise<void> {
  if (rows.length === 0) return;
  const text = rows.map(({ detail, ...row }) => buildStepFence(row, detail)).join("\n");
  const res = await fetch(`${BASE}/api/blackboard/entries`, {
    method: "POST",
    headers: { ...scopeHeaders(), "Content-Type": "application/json" },
    body: JSON.stringify({ text, author: "agent" }),
    signal: AbortSignal.timeout(PERCEPTION_TIMEOUT_MS),
  });
  await res.text();
}

const isOperation = (tool: string) => Object.prototype.hasOwnProperty.call(STEP_ROW_TOOLS, tool);

/**
 * Log one dispatched call. An operation's row is built and written on the
 * write chain, or held for the program running it. Returns at once; never
 * throws.
 */
export function logStep(tool: string, args: unknown, result: unknown, gateRefused: boolean): void {
  if (!isOperation(tool)) return;
  const call: LoggedCall = { tool, args, result, gateRefused };
  const held = programCalls.getStore();
  if (held !== undefined) {
    held.push(call);
    return;
  }
  enqueue(() => rowsOf([call]));
}

/**
 * BLACKBOARD — agent/human shared notebook of editable, event-logged lines.
 * Backend-persisted (GET/POST/PATCH/DELETE /api/blackboard*); a line added
 * here shows up live in the frontend Blackboard panel.
 *
 * ## One notebook per document (2026-08-04)
 *
 * The blackboard used to be addressable per PART (`part_id`/`scope`
 * arguments on every verb here) so a 100-part assembly wouldn't mix every
 * part's calculations into one notebook. Varun reversed that: the agent
 * session is already scoped per document, and the notebook the human reads
 * now matches it 1:1 — there is exactly one notebook per document, always.
 *
 * These tools therefore no longer accept a scope of any kind — there is
 * nothing to select, so the argument is gone from the schema entirely
 * rather than merely unused (an agent that still tried to target a part
 * would be writing into a notebook nothing displays, the exact
 * write-with-no-reader defect this closes). `blackboard_list` / the
 * document read still surfaces lines written under the old per-part model
 * before this change (the backend unions them in, tagged with which part
 * they were about — see `api-server/src/blackboard.rs`'s
 * `BlackboardManager::document_snapshot`), so nothing already written
 * became unreadable; there is simply no way to WRITE a new part-scoped line
 * from here any more.
 */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail, CONFIRM, confirmationRequired } from "../core.js";
import { typedErrorResult } from "../gates.js";

/** Wire shape of one Blackboard line (mirrors the frontend store). */
interface BlackboardLine {
  id: string;
  text: string;
  author: "user" | "agent";
  createdAt: number;
  updatedAt: number;
  /** Present only on a line unioned in from a legacy part-scoped notebook
   *  (see the module doc above) — which part it was originally about. */
  partId?: number;
}

// ── ask_choice: a closed question as a renderable card, BY CONSTRUCTION ────
//
// The board renders a ```roshera:choices``` fence as clickable buttons
// (roshera-app `ChoicesCard`); prose enumerations only get buttons through a
// deliberately narrow detector ("Option A:" at line start, ≥2 of them) that
// must never invent options — so a numbered list or inline prose produces no
// card and the human retypes the answer. Rather than loosening that
// detector, this tool makes the fenced form the path of least resistance:
// hand it the question and options, get back a fence that is correct by
// construction. The scalars are emitted with `JSON.stringify`, which is
// valid YAML (double-quoted flow scalars, newlines escaped as `\n`), so no
// authored text — colons, quotes, dashes, even line breaks — can change the
// YAML's shape or terminate the markdown fence early.

/** One option for `ask_choice`. `label` defaults to `value` when omitted. */
export interface AskChoiceOption {
  value: string;
  label?: string;
  detail?: string;
}

/**
 * Why (question, options) cannot become a valid choices card, or `null`
 * when it can. Typed refusals, never silent repairs: a padded, duplicated,
 * or blank option set is refused with the exact defect named — the
 * `.goosehints` contract ("every option must be one you would actually
 * accept") starts with the set being well-formed.
 */
export function askChoiceRefusal(
  question: string,
  options: AskChoiceOption[],
): string | null {
  if (question.trim().length === 0) {
    return "question is empty — a choices card must ask something";
  }
  if (options.length < 2) {
    return `a closed question needs at least 2 options, got ${options.length} — for a single proposal ask in prose instead`;
  }
  const seen = new Set<string>();
  for (const [i, o] of options.entries()) {
    if (o.value.trim().length === 0) {
      return `options[${i}].value is empty — the value is sent verbatim as the human's reply, it cannot be blank`;
    }
    if ((o.label ?? o.value).trim().length === 0) {
      return `options[${i}].label is empty — button text cannot be blank`;
    }
    if (seen.has(o.value)) {
      return `options share the value '${o.value}' — the clicked value must identify ONE option`;
    }
    seen.add(o.value);
  }
  return null;
}

/**
 * The exact ```roshera:choices``` fence the Blackboard renders as buttons.
 * Callers must have passed `askChoiceRefusal` first; this function only
 * formats. Shape mirrors `choicesCardSchema` (roshera-app
 * `blackboard-cards.ts`): `question` + `options[{value,label,detail?}]`,
 * YAML body, `selected` never authored here (the UI adds it when the human
 * answers).
 */
export function buildChoicesFence(question: string, options: AskChoiceOption[]): string {
  const lines = ["```roshera:choices", `question: ${JSON.stringify(question)}`, "options:"];
  for (const o of options) {
    lines.push(`  - value: ${JSON.stringify(o.value)}`);
    lines.push(`    label: ${JSON.stringify(o.label ?? o.value)}`);
    if (o.detail !== undefined && o.detail.trim().length > 0) {
      lines.push(`    detail: ${JSON.stringify(o.detail)}`);
    }
  }
  lines.push("```");
  return lines.join("\n");
}

// ── Step rows: one ```roshera:step``` row per operation, BY CONSTRUCTION ──
//
// The board shows each operation the agent ran as one short row: the
// operation's icon, a title (verb + object), ONE value and a status (Varun
// 2026-12-21: "each line of work that is executed ... with limited text").
// The server writes the row of every operation a tool runs (step_rows.ts, at
// the dispatch point); `blackboard_add_entry`'s `step` argument is for work no
// tool logs. Both build the JSON fence here, so the agent never hand-writes
// it, and a row too long to read at a glance is
// REFUSED with its count -- never cut short on screen. The app's schema
// (roshera-app src/lib/blackboard-cards.ts `stepCardSchema`) holds the same
// limit and list; roshera-app test/blackboard-step.test.mjs reads both.

/** Every operation a step row can name; the board draws one icon for each. */
export const STEP_OPS = ["box", "cylinder", "sphere", "cone", "torus", "sketch", "extrude", "revolve", "hole", "fillet", "chamfer", "shell", "union", "subtract", "intersect", "pattern-circular", "pattern-linear", "mirror", "move", "check", "measure", "section", "datum", "drawing", "import", "export", "dfm", "other"] as const;
export const STEP_STATUSES = ["done", "refused", "failed", "running", "unsure", "unchecked"] as const;
/** Title and value together, in characters as read (Ø and × count one). */
export const STEP_TITLE_MAX = 48;
export const STEP_REASON_MAX = 160;

export interface StepRow {
  op: string;
  title: string;
  value?: string;
  status: string;
  reason?: string;
  sequence?: number;
  part_id?: number;
}

const chars = (s: string) => [...s].length;

/** Why `step` cannot be a row, or `null` when it can. Typed refusals, never repairs. */
export function stepRefusal(step: StepRow): string | null {
  if (!(STEP_OPS as readonly string[]).includes(step.op)) {
    return `op '${step.op}' is not a step operation; use one of: ${STEP_OPS.join(", ")}`;
  }
  if (!(STEP_STATUSES as readonly string[]).includes(step.status)) {
    return `status '${step.status}' is not a step status; use one of: ${STEP_STATUSES.join(", ")}`;
  }
  const title = step.title.trim();
  if (title.length === 0) return "title is empty -- a step row names what was done (verb + object)";
  const value = step.value?.trim();
  const n = chars(title) + (value ? 1 + chars(value) : 0);
  if (n > STEP_TITLE_MAX) {
    return `title and value are ${n} characters; a step row holds at most ${STEP_TITLE_MAX} -- shorten the title, and put the rest in text (shown behind the row's arrow)`;
  }
  if (step.reason !== undefined) {
    if (step.reason.includes("\n")) return "reason is one line -- put the full message in text";
    if (chars(step.reason) > STEP_REASON_MAX) {
      return `reason is ${chars(step.reason)} characters; at most ${STEP_REASON_MAX} -- put the full message in text`;
    }
  }
  if (step.sequence !== undefined && !(Number.isInteger(step.sequence) && step.sequence >= 0)) {
    return "sequence is the timeline step number a tool returned: a whole number >= 0";
  }
  return null;
}

/** The exact fence the board renders as one row. Callers must have passed
 *  `stepRefusal` first; `detail` (markdown) opens behind the row's arrow. */
export function buildStepFence(step: StepRow, detail?: string): string {
  const row: Record<string, unknown> = { op: step.op, title: step.title.trim() };
  if (step.value !== undefined && step.value.trim().length > 0) row.value = step.value.trim();
  row.status = step.status;
  if (step.reason !== undefined && step.reason.trim().length > 0) row.reason = step.reason.trim();
  if (detail !== undefined && detail.trim().length > 0) row.detail = detail.trim();
  if (step.sequence !== undefined) row.sequence = step.sequence;
  if (step.part_id !== undefined) row.part_id = step.part_id;
  return ["```roshera:step", JSON.stringify(row), "```"].join("\n");
}

const STEP_FENCE_RE = /```roshera:step\n([\s\S]*?)\n?```/g;

/** A hand-written step fence in `text` is held to the same rules. */
export function textStepRefusal(text: string): string | null {
  for (const m of text.matchAll(STEP_FENCE_RE)) {
    let row: unknown;
    try {
      row = JSON.parse(m[1]);
    } catch {
      return "a roshera:step fence must hold JSON -- pass `step` instead and the row is built for you";
    }
    const r = row as Partial<StepRow>;
    if (typeof r?.op !== "string" || typeof r.title !== "string" || typeof r.status !== "string") {
      return "a roshera:step fence needs op, title and status -- pass `step` instead and the row is built for you";
    }
    const why = stepRefusal(r as StepRow);
    if (why !== null) return why;
  }
  return null;
}

// ── The plan line: one ```roshera:plan``` fence, checked before it is written ──
//
// The agent states its plan as ONE line (Blackboard round B3, 2026-12-21;
// Varun's decision 5): the steps it will take, each a step row's op, title
// and value. The board draws them dashed and fills each as the server's step
// rows arrive; the engineer can reorder, skip or remove a step, which
// rewrites the line and tells the agent. The plan is a fence in `text` -- no
// new tool, no new argument, so the resident tool text does not grow -- and a
// malformed one is refused here, with the app's own rules (roshera-app
// src/lib/blackboard-cards.ts `planCardSchema`; test/blackboard_plan.test.mjs
// reads both).

/** The ops a plan step can name: the step ops, plus `ask` (a question). */
export const PLAN_OPS = [...STEP_OPS, "ask"] as const;
export const PLAN_MAX_STEPS = 12;

const PLAN_FENCE_RE = /```roshera:plan\n([\s\S]*?)\n?```/g;

/** Why `text`'s plan fence cannot be drawn, or `null` (also when there is none). */
export function textPlanRefusal(text: string): string | null {
  const fences = [...text.matchAll(PLAN_FENCE_RE)];
  if (fences.length > 1) return "one plan per line -- put the whole plan in one roshera:plan fence";
  if (fences.length === 0) return null;
  let plan: unknown;
  try {
    plan = JSON.parse(fences[0][1]);
  } catch {
    return 'a roshera:plan fence must hold JSON: {"steps": [{"op", "title", "value"?}, ...]}';
  }
  const steps = (plan as { steps?: unknown })?.steps;
  if (!Array.isArray(steps) || steps.length < 1 || steps.length > PLAN_MAX_STEPS) {
    return `a plan has 1 to ${PLAN_MAX_STEPS} steps in "steps"`;
  }
  for (const [i, raw] of steps.entries()) {
    const step = raw as { op?: unknown; title?: unknown; value?: unknown; skip?: unknown };
    if (typeof step?.op !== "string" || !(PLAN_OPS as readonly string[]).includes(step.op)) {
      return `steps[${i}].op '${String(step?.op)}' is not a plan step; use one of: ${PLAN_OPS.join(", ")}`;
    }
    if (typeof step.title !== "string" || step.title.trim().length === 0) {
      return `steps[${i}].title is empty -- a plan step names what will be done (verb + object)`;
    }
    if (step.value !== undefined && (typeof step.value !== "string" || step.value.trim().length === 0)) {
      return `steps[${i}].value is ONE value as text ('R5'), or left out`;
    }
    if (step.skip !== undefined && step.skip !== true) {
      return `steps[${i}].skip is written by the board when the engineer skips a step; leave it out`;
    }
    const n = chars(step.title.trim()) + (typeof step.value === "string" ? 1 + chars(step.value.trim()) : 0);
    if (n > STEP_TITLE_MAX) {
      return `steps[${i}]: title and value are ${n} characters; a plan step holds at most ${STEP_TITLE_MAX}`;
    }
  }
  return null;
}

export function registerBlackboardTools(server: ToolHost) {
  server.tool(
    "blackboard_add_entry",
    "Your notebook TO the human: one or two sentences per entry, what you " +
      "did and why; a derivation after a blank line folds behind 'show " +
      "working'. Tools log each operation, refused or not; `step` is for " +
      "work no tool logs: op, title = verb + object, ONE value ('Ø15'), " +
      "status; over 48 characters is refused. LaTeX: $...$, " +
      "$$...$$, \\varnothing, \\times, \\pm. Returns the line id.",
    {
      text: z.string().optional().describe("markdown + $math$; with step, its detail"),
      author: z.enum(["agent", "user"]).default("agent").describe("who the line is attributed to"),
      step: z
        .object({
          op: z.string().describe("operation (a wrong one is refused with the list)"),
          title: z.string(),
          value: z.string().optional(),
          status: z.enum(STEP_STATUSES),
          reason: z.string().optional(),
          sequence: z.number().int().optional(),
        })
        .optional(),
    },
    async ({ text, author, step }) => {
      let line: string;
      if (step !== undefined) {
        const why = stepRefusal(step);
        if (why !== null) return typedErrorResult({ refused: true, reason: why });
        line = buildStepFence(step, text);
      } else if (text !== undefined && text.trim().length > 0) {
        const why = textStepRefusal(text) ?? textPlanRefusal(text);
        if (why !== null) return typedErrorResult({ refused: true, reason: why });
        line = text;
      } else {
        return typedErrorResult({ refused: true, reason: "nothing to write -- pass text, or step for one row of work" });
      }
      try {
        const entry = (await api("POST", "/api/blackboard/entries", {
          text: line,
          author,
        })) as BlackboardLine;
        return ok({ id: entry.id, author: entry.author, text: entry.text });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "blackboard_edit_entry",
    "EDIT a Blackboard line by id (from blackboard_list); appears live. Keep the " +
      "notebook truthful: when a recalculation changes a number you already " +
      "wrote, update the line rather than appending a correction.",
    {
      id: z.string().describe("line id from blackboard_list"),
      text: z.string().describe("new markdown + $math$ source"),
    },
    async ({ id, text }) => {
      const why = textStepRefusal(text) ?? textPlanRefusal(text);
      if (why !== null) return typedErrorResult({ refused: true, reason: why });
      try {
        const line = (await api(
          "PATCH",
          `/api/blackboard/entries/${encodeURIComponent(id)}`,
          { text },
        )) as BlackboardLine;
        return ok({ id: line.id, author: line.author, text: line.text });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "blackboard_list",
    "READ the Blackboard notebook: lines (id, author, text) in order. The human " +
      "can add and edit lines too — read it to pick up their notes and replies. " +
      "The one document-wide notebook; a line written under the old per-part " +
      "model before 2026-08-04 carries `partId` naming which part it was about.",
    {},
    async () => {
      try {
        const snap = (await api("GET", "/api/blackboard")) as {
          lines?: BlackboardLine[];
        };
        const lines = (snap.lines ?? []).map((l) => ({
          id: l.id,
          author: l.author,
          text: l.text,
          ...(l.partId !== undefined ? { partId: l.partId } : {}),
        }));
        return ok({ count: lines.length, lines });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "ask_choice",
    "THE way to ask the human a closed question (a clearance class, a " +
      "standard, a process, a datum): pass the question and the options, get " +
      "back a ```roshera:choices``` fence the Blackboard renders as clickable " +
      "buttons — correctly formed by construction, so the human never retypes " +
      "your list. Post the returned fence VERBATIM as its own line with " +
      "blackboard_add_entry (or end your reply with it). Only for a genuinely " +
      "closed set you can name; keep asking in prose when the answer is a " +
      "number, a name, or anything open. Every option must be one you would " +
      "actually accept.",
    {
      question: z.string().describe("the closed question, one sentence"),
      options: z
        .array(
          z.object({
            value: z
              .string()
              .describe("sent verbatim as the human's reply when clicked"),
            label: z.string().optional().describe("button text; defaults to value"),
            detail: z.string().optional().describe("secondary text beneath the label"),
          }),
        )
        .min(2)
        .describe("the closed set, >= 2 options you would all accept"),
    },
    async ({ question, options }) => {
      const reason = askChoiceRefusal(question, options);
      if (reason !== null) {
        return typedErrorResult({ refused: true, reason });
      }
      return ok({
        fence: buildChoicesFence(question, options),
        next: "post the fence verbatim as its own blackboard line (blackboard_add_entry), or end your reply with it",
      });
    },
  );

  server.tool(
    "blackboard_clear",
    "CLEAR the Blackboard notebook (every line + its event log), including " +
      "any legacy per-part notes it currently unions in. Destructive; no " +
      "geometry change. Needs confirm: true.",
    { confirm: CONFIRM },
    async ({ confirm }) => {
      if (confirm !== true) return confirmationRequired("blackboard_clear", "erases every notebook line and its event log");
      try {
        return ok(await api("POST", "/api/blackboard/clear", {}));
      } catch (e) {
        return fail(e);
      }
    },
  );
}

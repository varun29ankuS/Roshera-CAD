/**
 * Layer 3 — `cad_program` (spec `2026-07-20-mcp-scale-architecture-design.md`,
 * §Layer 3, slice S4). Composition WITH a certificate ledger: run a typed op
 * sequence against the SAME handler implementations individual calls use (via
 * the shared `validateOp` + `entry.handler` dispatch — no duplicated validation
 * or dispatch path), and return a per-op ledger of the certificates each op
 * already produces.
 *
 * Honesty contract (spec §3.3):
 *  - All ops are zod-validated UP FRONT; if ANY op is invalid the whole program
 *    is refused with a typed per-op validation report and ZERO ops execute.
 *  - Execution is sequential and STOPS on the first failing op. The ledger names
 *    exactly where it stopped; the rest were never attempted.
 *  - ATOMIC by default (2026-12-04, pilot P2: agents wiped the document with
 *    clear_parts 13 times to get rid of a failed program's prefix): on a stop,
 *    the timeline events the program recorded are undone through the server's
 *    history API (program_rollback.ts), each undo checked against the events
 *    the program recorded. The result says how many ops were rolled back, or —
 *    when the server refused an undo — which of its events it did not undo. It
 *    claims "as before" only when every recorded event was undone and the
 *    failing op did not merely time out client-side, and names the applied
 *    ops with an effect undo does not reach (a checkpoint, a notebook line, a
 *    sketch session, an exported file). `atomic: false` keeps the old contract: the completed prefix stays
 *    applied and live, and undo is the caller's explicit next call.
 *
 * Footgun guards (spec §S4.3): ops may not be meta-tools (no recursion through
 * find_tool/describe_tool/invoke/workbench/cad_program) and may not be the
 * destructive clear_parts/delete_part unless the program sets allow_destructive.
 */

import { z } from "zod";
import { ToolHost, ToolTable } from "./registry.js";
import { validateOp, UnknownToolError, rankTools } from "./metatools.js";
import { ok } from "./core.js";
import {
  typedErrorResult,
  markUnverified,
  restoreUnverifiedAfterRollback,
  type UnverifiedMark,
} from "./gates.js";
import { READ_TOOLS } from "./effects.js";
import {
  insideAtomicProgram,
  readTimelineBaseline,
  rollbackSince,
  type RollbackReport,
  type TimelineBaseline,
} from "./program_rollback.js";
import { McpError } from "@modelcontextprotocol/sdk/types.js";
import {
  collectPlaceholders,
  substitutePlaceholders,
  type PlaceholderRef,
} from "./program_chaining.js";

/** Max ops per program (spec S4.1, slice-1 cap). */
export const MAX_OPS = 50;

/** Meta-tools may never appear as a program op (no recursion / no funnel-in-batch). */
const META_OPS = new Set<string>([
  "find_tool",
  "describe_tool",
  "invoke",
  "workbench",
  "cad_program",
]);

/** Destructive ops gated behind an explicit allow_destructive flag. */
const DESTRUCTIVE_OPS = new Set<string>(["clear_parts", "delete_part"]);

/**
 * Ops that move the timeline itself — its cursor, its recording branch, its
 * branches or its whole history. An atomic program's rollback undoes the
 * events the program recorded on ONE branch; it cannot exactly undo an undo,
 * a branch switch, a merge or a cleared history, so an atomic program refuses
 * them up front (run them outside the program, or set atomic: false).
 */
const TIMELINE_MOVING_OPS = new Set<string>([
  "timeline_undo",
  "timeline_redo",
  "timeline_switch",
  "timeline_branch",
  "timeline_merge",
  "clear_timeline",
]);

/**
 * Applied ops with an effect a rollback does not reach, so it stays. Named in
 * the rollback note, never silently claimed undone. Each entry says what
 * stays. Two kinds:
 *   - no timeline event at all: a checkpoint (`create_checkpoint` keeps its
 *     own store), a notebook line (blackboard.rs), a guidance decision (the
 *     guidance module records none), an exported file;
 *   - a timeline event whose undo does not reach the state: every csketch op
 *     records a `csketch_*` event (csketch.rs), and the rollback undoes it,
 *     but the sketch SESSION lives in the api-server's sketch manager, which a
 *     model replay does not touch.
 */
const UNDO_DOES_NOT_REACH: Readonly<Record<string, string>> = {
  timeline_checkpoint: "the checkpoint and its notebook line",
  blackboard_add_entry: "the notebook line",
  guidance_decide: "the recorded decision",
  psketch_begin: "the sketch session",
  psketch_add_entity: "the entity, in the sketch session",
  psketch_constrain: "the constraint, in the sketch session",
  psketch_solve: "the solved positions, in the sketch session",
  psketch_op: "the edit, in the sketch session",
  psketch_edit: "the edit, in the sketch session",
  export_part: "the exported file",
  drawing_export_sheet: "the exported sheet file",
};

/** Ops that change nothing on the server (they only compose an answer), so
 *  a program that ran only these and reads has nothing to roll back. */
const NO_SERVER_EFFECT = new Set<string>(["ask_choice"]);

/** The failing op's error says the CLIENT gave up waiting (core.ts `api()`):
 *  the server may still finish it, and record its event, after a rollback. */
const CLIENT_GAVE_UP = /→ timed out after \d+ms|→ network error:/;

/** An applied op whose effect a rollback leaves in place. */
interface KeptOp {
  index: number;
  tool: string;
  stays: string;
}

interface ValidationIssue {
  index: number;
  tool: string;
  reason: string;
}

// ─── Output→input chaining (2026-08-09) ─────────────────────────────────────
//
// Args used to be LITERAL: no result of one op could reach a later op's args,
// which forced every id-returning call (psketch_begin) OUTSIDE the program and
// split the canonical begin→polyline→extrude flow across MCP turns. The
// minimal honest mechanism: a string arg that is EXACTLY `$N.<dot.path>` or
// `$prev.<dot.path>` (whole string — never interpolated inside a longer one)
// is replaced, just before the op runs, by that field of op N's (or the
// immediately preceding op's) parsed JSON result. What stays honest:
//   - references are validated UP FRONT (forward/self references refuse the
//     whole program with zero execution, same as any bad op);
//   - schema validation of a placeholder-carrying op MOVES to execution time,
//     right after substitution — it cannot run earlier because the value does
//     not exist yet. The tool description says so; every other op keeps the
//     up-front guarantee unchanged;
//   - an unresolvable path (op returned no JSON / key absent) is a typed
//     ledger error naming the placeholder AND the keys that were available,
//     and stops the program there — no guessing, no partial substitution;
//   - `$$` at the start of a string escapes a literal `$` (applied uniformly
//     to every op's string args, placeholder-carrying or not).

// The rule itself lives in ./program_chaining.ts (no imports), so roshera-app's
// concept build resolves `$N.key` exactly as this tool does.

/**
 * The parsed JSON of a successful op result's first JSON text block — the
 * source side of chaining. Null when the op returned no JSON (image-only
 * results): chaining from such an op fails typed, never silently.
 */
function firstJsonOf(result: any): unknown | null {
  const content: any[] = Array.isArray(result?.content) ? result.content : [];
  for (const c of content) {
    if (c?.type === "text" && typeof c.text === "string") {
      try {
        const data = JSON.parse(c.text);
        if (data && typeof data === "object") return data;
      } catch {
        // not JSON — keep looking
      }
    }
  }
  return null;
}

interface LedgerEntry {
  index: number;
  tool: string;
  ok: boolean;
  certificate?: unknown;
  summary?: string;
  error?: string;
}

/**
 * Extract the certificate (perception/soundness block) an op's own result
 * already carries. Every mutating tool returns `{content:[{type:"text",
 * text: JSON}]}` whose JSON carries a `perception` field (the "SOUND ✓ …" verdict
 * line or object) — that IS the certificate, byte-for-byte what a single call
 * produced. Tools that return no perception (e.g. render_part → image content)
 * get a short summary instead. Never fabricates a verdict.
 */
function extractCertificate(result: any): {
  certificate?: unknown;
  summary?: string;
} {
  const content: any[] = Array.isArray(result?.content) ? result.content : [];
  const textBlocks = content
    .filter((c) => c?.type === "text" && typeof c.text === "string")
    .map((c) => c.text as string);

  for (const t of textBlocks) {
    try {
      const data = JSON.parse(t);
      if (data && typeof data === "object" && "perception" in data) {
        return { certificate: (data as any).perception };
      }
    } catch {
      // not JSON — fall through to summary
    }
  }

  // No perception block — record ok + a compact summary of what came back.
  const hasImage = content.some((c) => c?.type === "image");
  for (const t of textBlocks) {
    try {
      const data = JSON.parse(t);
      if (data && typeof data === "object") {
        const keys = Object.keys(data);
        return {
          summary:
            `ok — returned {${keys.join(", ")}}` +
            (hasImage ? " + image content" : "") +
            " (no soundness certificate on this op)",
        };
      }
    } catch {
      // non-JSON text
    }
  }
  if (hasImage) {
    return { summary: "ok — image content (no soundness certificate on this op)" };
  }
  const firstText = textBlocks[0];
  return {
    summary: firstText
      ? `ok — ${firstText.slice(0, 120)}`
      : "ok — no textual result",
  };
}

/** First text content block of a failed op result (the "ERROR: …" message). */
function errorTextOf(result: any): string {
  const content: any[] = Array.isArray(result?.content) ? result.content : [];
  const t = content.find(
    (c) => c?.type === "text" && typeof c.text === "string",
  );
  return t ? String(t.text) : "op failed with no error message";
}

export function registerCadProgram(host: ToolHost, table: ToolTable): void {
  host.tool(
    "cad_program",
    "Run up to 50 tool ops as ONE certified program through the SAME handlers " +
      "as single calls. ALL ops are schema-validated first; one bad op " +
      "refuses the WHOLE program (per-op report, nothing runs). Execution is " +
      "sequential and STOPS at the first failure as an ERROR: LEDGER " +
      "{completed, total, ops:[{index, tool, ok, certificate|error}]} " +
      "(certificate = the op's soundness verdict). ATOMIC by default: a failure " +
      "undoes the program's timeline events and says how many ops were rolled " +
      "back (or what stayed applied); atomic:false keeps the prefix live. No " +
      "meta/composition ops, nor clear_parts/delete_part without " +
      "allow_destructive. A many-vertex profile is ONE polyline op " +
      "(single-point runs past 8 refuse typed). " +
      "CHAINING: a string arg exactly '$N.key' or '$prev.key' (dot-path into " +
      "an earlier op's result) resolves before the op runs — begin, polyline " +
      "{csketch_id:'$0.csketch_id'}, extrude is ONE program (a bad path " +
      "refuses typed; '$$' escapes '$').",
    {
      name: z
        .string()
        .optional()
        .describe("optional label for the program (echoed in the ledger)"),
      ops: z
        .array(
          z.object({
            tool: z.string().min(1).describe("exact tool name (from find_tool)"),
            args: z
              .record(z.any())
              .optional()
              .describe("the tool's arguments (validated by its own schema)"),
          }),
        )
        .min(1)
        .max(MAX_OPS)
        .describe(`ordered ops to run (1..${MAX_OPS})`),
      allow_destructive: z
        .boolean()
        .optional()
        .describe(
          "permit clear_parts/delete_part ops (footgun guard; default false)",
        ),
      atomic: z
        .boolean()
        .optional()
        .describe("default true: roll back on failure; false: keep completed ops"),
    },
    async ({ name, ops, allow_destructive, atomic }, extra) => {
      const total = ops.length;
      const allowDestructive = allow_destructive === true;
      const isAtomic = atomic !== false;

      // ── PHASE 1: validate EVERY op up front (cheap honesty) ────────────────
      // Resolve + zod-validate through each tool's own schema (the identical
      // validateOp path invoke runs) and apply the meta/destructive guards.
      // Any issue fails the whole program with ZERO execution.
      const issues: ValidationIssue[] = [];
      const parsedOps: {
        tool: string;
        parsed: any;
        /** Raw args of a placeholder-carrying op — substituted, THEN schema-
         *  validated, at execution time (the value does not exist earlier). */
        deferred?: { raw: any };
      }[] = [];
      for (let i = 0; i < ops.length; i++) {
        const { tool, args } = ops[i];
        if (META_OPS.has(tool)) {
          issues.push({
            index: i,
            tool,
            reason:
              `'${tool}' is a meta/composition tool and cannot be a program op ` +
              "(no recursion; call the concrete tools directly).",
          });
          parsedOps.push({ tool, parsed: undefined });
          continue;
        }
        if (isAtomic && TIMELINE_MOVING_OPS.has(tool)) {
          issues.push({
            index: i,
            tool,
            reason:
              `'${tool}' moves the timeline itself, which an atomic program's ` +
              "rollback cannot undo exactly; run it outside the program, or set " +
              "atomic: false on the program.",
          });
          parsedOps.push({ tool, parsed: undefined });
          continue;
        }
        if (DESTRUCTIVE_OPS.has(tool) && !allowDestructive) {
          issues.push({
            index: i,
            tool,
            reason:
              `'${tool}' is destructive; set allow_destructive: true on the ` +
              "program to permit it.",
          });
          parsedOps.push({ tool, parsed: undefined });
          continue;
        }
        // Chaining: an op whose args carry placeholders cannot be schema-
        // validated before its inputs exist. Its REFERENCES are validated
        // here (tool must exist; targets must be earlier ops); its schema
        // validation moves to execution time, right after substitution.
        const refs: PlaceholderRef[] = [];
        collectPlaceholders(args ?? {}, refs);
        if (refs.length > 0) {
          if (!table.has(tool)) {
            const near = rankTools(table, tool, undefined, 5).map((r) => r.name);
            issues.push({
              index: i,
              tool,
              reason:
                `unknown tool '${tool}'` +
                (near.length ? ` (did you mean: ${near.join(", ")}?)` : ""),
            });
            parsedOps.push({ tool, parsed: undefined });
            continue;
          }
          const bad = refs.find((r) =>
            r.target === "prev" ? i === 0 : r.target >= i,
          );
          if (bad) {
            issues.push({
              index: i,
              tool,
              reason:
                `'${bad.token}' references ` +
                (bad.target === "prev"
                  ? "the previous op, but this is the first op"
                  : `op ${bad.target}, which does not run before op ${i}`) +
                " — a placeholder may only read an EARLIER op's result.",
            });
            parsedOps.push({ tool, parsed: undefined });
            continue;
          }
          parsedOps.push({ tool, parsed: undefined, deferred: { raw: args ?? {} } });
          continue;
        }
        try {
          // No placeholders: full up-front schema validation, on the args
          // with the uniform `$$`→`$` unescape applied (a pure transform —
          // with no placeholders present, results are never consulted).
          const literal = substitutePlaceholders(args ?? {}, i, []);
          const { parsed } = await validateOp(table, tool, literal);
          parsedOps.push({ tool, parsed });
        } catch (e) {
          const reason =
            e instanceof UnknownToolError
              ? `unknown tool '${tool}'` +
                (e.nearest.length ? ` (did you mean: ${e.nearest.join(", ")}?)` : "")
              : e instanceof McpError
                ? e.message
                : e instanceof Error
                  ? e.message
                  : String(e);
          issues.push({ index: i, tool, reason });
          parsedOps.push({ tool, parsed: undefined });
        }
      }

      if (issues.length > 0) {
        const report = ok({
          ok: false,
          stage: "validation",
          name: name ?? null,
          total,
          executed: 0,
          errors: issues,
          note:
            "No ops were executed — validation failed up front (every op is " +
            "checked before any runs, so a bad batch costs nothing). Fix the " +
            "listed ops and resubmit.",
        });
        (report as any).isError = true;
        return report;
      }

      // ── BASELINE (atomic only): the timeline before the first op ──────────
      // Read only when some op can record an event; a program of reads has
      // nothing to roll back. If it cannot be read, NOTHING runs: an atomic
      // program that could not roll back would be a pretence.
      let baseline: TimelineBaseline | null = null;
      if (isAtomic && parsedOps.some(({ tool }) => !READ_TOOLS.has(tool))) {
        try {
          baseline = await readTimelineBaseline();
        } catch (e) {
          const why = e instanceof Error ? e.message : String(e);
          return typedErrorResult({
            ok: false,
            stage: "atomic_baseline",
            name: name ?? null,
            total,
            executed: 0,
            error_code: "atomic_baseline_unavailable",
            reason:
              "an atomic program reads the timeline before its first op so it can " +
              `undo them on a failure, and that read failed: ${why}`,
            hint:
              "No ops were executed. Retry; or pass atomic: false to run the " +
              "program without rollback (a failure then leaves the completed ops applied).",
            retryable: true,
          });
        }
      }
      // Gate 6's record before the first op, for a complete rollback to put back.
      const gate6Mark: UnverifiedMark | null = baseline !== null ? markUnverified() : null;
      const liveTail = (n: number) =>
        isAtomic
          ? `The ${n} op(s) before this ran; the program rolls them back (see its note).`
          : `The ${n} op(s) before this ran and their state is live.`;

      // ── PHASE 2: execute sequentially, STOP on the first failure ───────────
      const ledger: LedgerEntry[] = [];
      /** Parsed JSON result of each completed op — the chaining source. */
      const chainResults: (unknown | null)[] = [];
      let completed = 0;
      let stoppedAt: number | null = null;
      for (let i = 0; i < parsedOps.length; i++) {
        const { tool, deferred } = parsedOps[i];
        // present — phase 1 resolved it (validateOp, or table.has for deferred)
        const entry = table.get(tool)!;
        let parsed = parsedOps[i].parsed;
        if (deferred) {
          // Resolve placeholders against the completed prefix, then run the
          // SAME validateOp a direct call runs — deferred, not skipped.
          let substituted: unknown;
          try {
            substituted = substitutePlaceholders(deferred.raw, i, chainResults);
          } catch (e) {
            ledger.push({
              index: i,
              tool,
              ok: false,
              error:
                `placeholder resolution failed: ` +
                (e instanceof Error ? e.message : String(e)) +
                `. ${liveTail(i)}`,
            });
            stoppedAt = i;
            break;
          }
          try {
            parsed = (await validateOp(table, tool, substituted)).parsed;
          } catch (e) {
            ledger.push({
              index: i,
              tool,
              ok: false,
              error:
                (e instanceof Error ? e.message : String(e)) +
                " (schema-validated at execution time, after placeholder resolution)",
            });
            stoppedAt = i;
            break;
          }
        }
        let result: any;
        try {
          // DISPATCH PARITY: the same handler a direct/invoke call runs.
          // A batch op inside an atomic program leaves its undo to the program.
          result = await (baseline !== null
            ? insideAtomicProgram(async () => entry.handler(parsed, extra))
            : entry.handler(parsed, extra));
        } catch (e) {
          // A handler that throws (rather than returning a typed fail) — record
          // and stop; the state is whatever the throwing op left behind.
          ledger.push({
            index: i,
            tool,
            ok: false,
            error: e instanceof Error ? e.message : String(e),
          });
          stoppedAt = i;
          break;
        }
        if (result?.isError === true) {
          // Typed refusal / unsound halt / timeout / network error surfaced
          // by the handler as an error result — stop here (stop-on-first-
          // error). Refusals and halts are error results by convention
          // (gates.ts `typedErrorResult`), so this one rule catches them.
          ledger.push({ index: i, tool, ok: false, error: errorTextOf(result) });
          stoppedAt = i;
          break;
        }
        const cert = extractCertificate(result);
        ledger.push({ index: i, tool, ok: true, ...cert });
        chainResults[i] = firstJsonOf(result);
        completed += 1;
      }

      const allOk = stoppedAt === null;
      let note: string;
      let rollback: (RollbackReport & { kept_by_undo: KeptOp[] }) | undefined;
      if (allOk) {
        note =
          "All ops completed; each ledger entry carries the op's own certificate. " +
          "State matches the ledger.";
      } else if (!isAtomic) {
        note =
          `Stopped at op ${stoppedAt} (${ledger[ledger.length - 1]?.tool}). No rollback: ` +
          `the first ${completed} op(s) are applied and live; ops after the stop were ` +
          "never attempted. State matches the ledger exactly — undo/truncate is your " +
          "explicit next call.";
      } else if (baseline === null) {
        // Atomic, but every op is a read: nothing was recorded, nothing to undo.
        note =
          `Stopped at op ${stoppedAt} (${ledger[ledger.length - 1]?.tool}). Every op in ` +
          "the program is a read, so nothing changed; ops after the stop were never attempted.";
      } else {
        const stop = stoppedAt as number;
        const r = await rollbackSince(baseline);
        // The ops that ran (the failing one only if it got as far as an
        // effect, which a failure here never reports) with an effect undo
        // does not reach.
        const kept: KeptOp[] = [];
        for (let i = 0; i < stop; i++) {
          const stays = UNDO_DOES_NOT_REACH[parsedOps[i].tool];
          if (stays) kept.push({ index: i, tool: parsedOps[i].tool, stays });
        }
        const incomplete = (reason: string) => {
          r.reason = r.complete ? reason : `${r.reason}; also, ${reason}`;
          r.complete = false;
        };
        // Applied ops that change the server, are not in the list above, and
        // the timeline holds no event from the program at all: they ran, undo
        // cannot see them, so "as before" cannot be claimed.
        const unrecorded =
          r.events_found === 0
            ? parsedOps
                .slice(0, stop)
                .map(({ tool }, index) => ({ index, tool }))
                .filter(
                  ({ tool }) =>
                    !READ_TOOLS.has(tool) && !NO_SERVER_EFFECT.has(tool) && !(tool in UNDO_DOES_NOT_REACH),
                )
            : [];
        if (unrecorded.length > 0) {
          incomplete(
            `op(s) ${unrecorded.map((u) => `${u.index} (${u.tool})`).join(", ")} ran but the ` +
              "timeline holds no event from this program, so there was nothing to undo and " +
              "whatever they changed is still live",
          );
        }
        // The failing op itself may not have failed on the server: the
        // client stopped waiting. Its event can land after this rollback.
        if (CLIENT_GAVE_UP.test(ledger[stop]?.error ?? "")) {
          incomplete(
            `op ${stop} (${parsedOps[stop].tool}) failed because the client stopped waiting ` +
              "for the server, which may still finish it and record its event after this " +
              "rollback — check timeline_history and list_parts",
          );
        }
        // Gate 6 follows the document: after a COMPLETE rollback the undone
        // ops' work no longer exists, so it is not unverified work. An
        // incomplete rollback leaves the record as the ops left it. The
        // server's own record still counts what the undone ops built (a halted
        // failing op's applied steps included), and gates.ts keeps that as a
        // residue gate 6 names, so the next checkpoint is never a dead end.
        if (r.complete && gate6Mark !== null) {
          const ran = parsedOps.slice(0, stop).map(({ tool }) => tool);
          if (/"halted"\s*:/.test(ledger[stop]?.error ?? "")) ran.push(parsedOps[stop].tool);
          restoreUnverifiedAfterRollback(gate6Mark, ran);
        }
        rollback = { ...r, kept_by_undo: kept };
        const keptText = kept.length
          ? ` Kept, because undo does not reach them: ${kept
              .map((k) => `op ${k.index} ${k.tool} (${k.stays})`)
              .join("; ")}.`
          : "";
        const head =
          `Stopped at op ${stop} (${ledger[ledger.length - 1]?.tool}); ops after it were ` +
          "never attempted.";
        note = r.complete
          ? `${head} Rolled back ${completed} op(s); the document is as it was before the ` +
            `program (${r.events_undone} timeline event(s) undone, including any the ` +
            `failing op recorded).${keptText}` +
            (r.events_undone > 0
              ? " This session's verification record is back to before the program. The " +
                "server's own record is not reduced by an undo, so if it still counts the " +
                "undone ops the next checkpoint says so: pass skip_verification there, or " +
                "verify_part a live part."
              : "")
          : `${head} ROLLBACK INCOMPLETE: ${r.reason}. Undid ${r.events_undone} of ` +
            `${r.events_found} timeline event(s) the program recorded; the document is NOT ` +
            "as it was before the program. rollback.remaining lists the program's events " +
            "this rollback did not undo, newest first: check timeline_history / list_parts, " +
            `then undo with timeline_undo (one call each) or carry on from here.${keptText}`;
      }

      const report = {
        ok: allOk,
        name: name ?? null,
        completed,
        total,
        stopped_at: stoppedAt,
        atomic: isAtomic,
        ops: ledger,
        ...(rollback ? { rollback } : {}),
        note,
      };
      // A stopped program did not do what was asked: it is a FAILURE the
      // client sees (error result, ledger in structuredContent), the same way
      // a refused op or a validation stop is — never an MCP success whose only
      // tell is `ok:false` buried in the body.
      return allOk ? ok(report) : typedErrorResult(report);
    },
  );
}

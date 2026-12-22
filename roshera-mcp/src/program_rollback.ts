/**
 * `cad_program`'s atomic rollback (pilot 2026-12-04, P2): a program that
 * stops at a failing op undoes exactly the timeline events its ops recorded,
 * through the server's existing history API — no new route.
 *
 * WHY EVENTS, NOT OPS. One op can record several events (`boolean_many` steps,
 * a csketch op plus its extrude) and a read records none; the failing op may
 * itself have recorded events before it stopped. So the program counts what
 * the TIMELINE says it recorded:
 *
 *   baseline  before the first op: the highest event sequence number on any
 *             branch (`GET /api/timeline/sessions` names every branch with
 *             events and settles the recorder; `GET /api/timeline/history/
 *             {branch}?start=` pages each one). Sequence numbers are burned
 *             globally and monotonically (timeline-engine `append_internal`),
 *             so every event the program records has a higher one.
 *   rollback  after the failure: the events above the baseline, then
 *             `POST /api/timeline/undo` until they are all undone. Each undo
 *             steps the document's applied head back over one ACTION (every
 *             step one request recorded -- a box's create and placement) and
 *             re-derives the live model (handlers/timeline.rs `perform_undo`);
 *             its answer lists the steps in `event_ids` (one `event_id` from a
 *             server before actions). The undone events stay as a redo tail
 *             that the next new operation discards.
 *
 * WHAT IS CHECKED, NOT ASSUMED. Each undo names the events it stepped over;
 * every one must be the program's. A foreign one (another client recorded during
 * the program) is put back with one redo and the rollback stops there. An
 * undo the server refuses (a replay boundary, history moved, the rate
 * limiter) stops it too. Either way the report says how many were undone and
 * which of the program's events it did not undo — the document is then NOT as
 * before, and the report says so.
 *
 * WHY NOT TRUNCATE. `/api/timeline/truncate` refuses a protected branch, and
 * `main` is protected, so it cannot serve the ordinary case.
 */

import { AsyncLocalStorage } from "node:async_hooks";
import { api, ApiError } from "./core.js";
import { timelineUndoSessionId } from "./tools/timeline.js";

/** History page size; the route's `limit` is uncapped server-side. */
const HISTORY_PAGE = 1000;

/** The timeline before the program: the highest event sequence on any branch
 *  (null when the document has no events at all). */
export interface TimelineBaseline {
  maxSequence: number | null;
}

/** One recorded event, as the rollback reports it. */
export interface RolledEvent {
  sequence: number;
  operation_type: string;
  branch: string;
}

export interface RollbackReport {
  /** True when every event the program recorded was undone. */
  complete: boolean;
  /** Events the program recorded (above the baseline). */
  events_found: number;
  events_undone: number;
  /** Undone events, newest first. */
  undone: RolledEvent[];
  /** The program's events this rollback did not undo (only when not
   *  complete). Still applied unless another client undid them meanwhile. */
  remaining: RolledEvent[];
  /** Why the rollback stopped short (only when not complete). */
  reason?: string;
}

/** A baseline or rollback read that did not answer in the shape the server
 *  documents — never treated as "no events". */
export class TimelineReadError extends Error {}

function eventsOf(page: unknown, what: string): any[] {
  if (Array.isArray(page)) return page;
  // A quarantined document answers {events, durability}: the served events
  // are the clean prefix of its persisted log (handlers/timeline.rs
  // get_history).
  if (page && typeof page === "object" && Array.isArray((page as any).events)) {
    return (page as any).events;
  }
  throw new TimelineReadError(`${what} answered without an event list`);
}

/** Every branch that has recorded events (settles the recorder first). */
async function branchesWithEvents(): Promise<string[]> {
  const r = await api("GET", "/api/timeline/sessions");
  const sessions = r?.sessions;
  if (!Array.isArray(sessions)) {
    throw new TimelineReadError("GET /api/timeline/sessions answered without a sessions list");
  }
  const branches = new Set<string>();
  for (const s of sessions) {
    if (s?.kind === "live" && typeof s.branch_id === "string") branches.add(s.branch_id);
  }
  return [...branches];
}

/** The events of `branch` whose sequence is at least `from`, ascending. */
async function eventsFrom(branch: string, from: number): Promise<any[]> {
  const out: any[] = [];
  let start = from;
  for (;;) {
    const page = eventsOf(
      await api(
        "GET",
        `/api/timeline/history/${encodeURIComponent(branch)}?start=${start}&limit=${HISTORY_PAGE}`,
      ),
      `GET /api/timeline/history/${branch}`,
    );
    let top = -1;
    for (const e of page) {
      if (typeof e?.sequence_number !== "number" || typeof e?.id !== "string") {
        throw new TimelineReadError(`history of ${branch} carried an event without id/sequence_number`);
      }
      if (e.sequence_number >= from) out.push(e);
      top = Math.max(top, e.sequence_number);
    }
    if (page.length < HISTORY_PAGE) return out;
    start = top + 1;
  }
}

/** Read the baseline. Throws (ApiError / TimelineReadError) when it cannot. */
export async function readTimelineBaseline(): Promise<TimelineBaseline> {
  let maxSequence: number | null = null;
  for (const branch of await branchesWithEvents()) {
    for (const e of await eventsFrom(branch, 0)) {
      maxSequence = maxSequence === null ? e.sequence_number : Math.max(maxSequence, e.sequence_number);
    }
  }
  return { maxSequence };
}

function why(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  return e instanceof Error ? e.message : String(e);
}

/** Undo every event recorded since `baseline`, checking each one. */
export async function rollbackSince(baseline: TimelineBaseline): Promise<RollbackReport> {
  const from = baseline.maxSequence === null ? 0 : baseline.maxSequence + 1;
  const found = new Map<string, RolledEvent>();
  try {
    for (const branch of await branchesWithEvents()) {
      for (const e of await eventsFrom(branch, from)) {
        found.set(e.id, {
          sequence: e.sequence_number,
          operation_type: typeof e.operation_type === "string" ? e.operation_type : "unknown",
          branch,
        });
      }
    }
  } catch (e) {
    return {
      complete: false,
      events_found: 0,
      events_undone: 0,
      undone: [],
      remaining: [],
      reason: `could not read which events the program recorded, so nothing was undone: ${why(e)}`,
    };
  }
  const newestFirst = () => [...found.values()].sort((a, b) => b.sequence - a.sequence);
  const total = found.size;
  const branches = new Set([...found.values()].map((e) => e.branch));
  if (branches.size > 1) {
    return {
      complete: false,
      events_found: total,
      events_undone: 0,
      undone: [],
      remaining: newestFirst(),
      reason:
        `events were recorded on ${branches.size} branches (${[...branches].join(", ")}) since the ` +
        "program started; undo steps one branch, so nothing was undone",
    };
  }
  const undone: RolledEvent[] = [];
  const session_id = timelineUndoSessionId();
  while (found.size > 0) {
    let r: any;
    try {
      r = await api("POST", "/api/timeline/undo", { session_id });
    } catch (e) {
      return stopped(`undo failed: ${why(e)}`);
    }
    if (!r || r.success !== true || typeof r.event_id !== "string") {
      const said = typeof r?.message === "string" ? r.message : JSON.stringify(r);
      return stopped(`the server refused the undo: ${said}`);
    }
    // One undo takes off one ACTION -- every step one request recorded (a
    // box's create and placement) -- and lists them all in `event_ids`. A
    // server from before actions names one step in `event_id`.
    const moved: string[] =
      Array.isArray(r.event_ids) && r.event_ids.length > 0 && r.event_ids.every((id: unknown) => typeof id === "string")
        ? r.event_ids
        : [r.event_id];
    const foreign = moved.find((id) => !found.has(id));
    if (foreign !== undefined) {
      // Stepped over an event the program did not record: put it back.
      let back: string;
      try {
        const redo = await api("POST", "/api/timeline/redo", { session_id });
        back = redo?.success === true ? "it was redone" : `its redo was refused: ${redo?.message ?? JSON.stringify(redo)}`;
      } catch (e) {
        back = `its redo failed: ${why(e)}`;
      }
      return stopped(
        `the next undo stepped over event ${foreign}, which the program did not record ` +
          `(another client recorded it meanwhile); ${back}`,
      );
    }
    // Newest first, as the report lists them.
    for (const id of [...moved].reverse()) {
      const mine = found.get(id);
      if (mine) {
        found.delete(id);
        undone.push(mine);
      }
    }
  }
  return { complete: true, events_found: total, events_undone: undone.length, undone, remaining: [] };

  function stopped(reason: string): RollbackReport {
    return {
      complete: false,
      events_found: total,
      events_undone: undone.length,
      undone,
      remaining: newestFirst(),
      reason,
    };
  }
}

// ─── A batch tool is all or nothing too ─────────────────────────────────────
//
// `boolean_many` and `drill_pattern` run many server operations in one call and
// stop at the first that fails. They used to leave what ran before the stop:
// `boolean_many` a base with half its cuts, `drill_pattern` every bore cylinder
// it had made and not yet subtracted (CADGenBench run 101: 28 stray bodies).

/** Set while an atomic program runs its ops: the program takes everything back
 *  itself, and an op that also undid its own steps would hide them from it. */
const programOwnsRollback = new AsyncLocalStorage<true>();

export function insideAtomicProgram<T>(run: () => Promise<T>): Promise<T> {
  return programOwnsRollback.run(true, run);
}

/** What a stopped batch says about the steps it had already made. */
export interface BatchUndo {
  /** True when the document is as it was before the call. */
  rolled_back: boolean;
  /** Why it is not, or what was taken back. */
  rollback: string;
}

export interface Batch {
  /** Take back the `applied` server operations this batch made. `null` inside
   *  an atomic program, which rolls back as a whole. */
  takeBack(applied: number): Promise<BatchUndo | null>;
}

/** Start a batch: read where the timeline stands. Throws when it cannot — a
 *  batch that could not be taken back does not start. */
export async function beginBatch(): Promise<Batch> {
  if (programOwnsRollback.getStore()) {
    return { takeBack: async () => null };
  }
  let baseline: TimelineBaseline;
  try {
    baseline = await readTimelineBaseline();
  } catch (e) {
    throw new TimelineReadError(
      "nothing was run: this call undoes itself when a step fails, and the timeline it " +
        `would be undone on could not be read: ${why(e)}`,
    );
  }
  return {
    async takeBack(applied) {
      const r = await rollbackSince(baseline);
      if (r.complete && (applied === 0 || r.events_found > 0)) {
        return {
          rolled_back: true,
          rollback: `everything this call did was undone (${r.events_undone} step(s)); the document is as before`,
        };
      }
      const left = r.remaining.map((e) => `${e.sequence} ${e.operation_type}`).join(", ");
      return {
        rolled_back: false,
        rollback:
          `NOT fully undone: ${r.reason ?? "the timeline holds no step of this call"}` +
          (left ? `. Still applied: ${left}` : "") +
          ". Check list_parts",
      };
    },
  };
}

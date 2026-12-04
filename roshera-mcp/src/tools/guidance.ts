/**
 * Agent guidance, phase 1: the engineering rulebook's reading of a part or a
 * sheet, and a stated decision recorded as the reading of the part.
 *
 *   guidance_status   GET  /api/guidance/status?part_id=N | drawing_id=UUID
 *   guidance_review   GET  /api/guidance/review?part_id=N | drawing_id=UUID
 *   guidance_decide   POST /api/guidance/decisions
 *
 * Every sheet edit already answers what it did to the rules and the next
 * calls (drawing_delta.ts); these read the same rulebook on demand. A
 * decision is evidence -- what was said and why -- never a fact about the
 * part, and is refused without its reason.
 */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail, PART_ID_DOC } from "../core.js";
import { rulesLines, nextLines } from "../drawing_delta.js";

const target = {
  part_id: z.number().int().optional().describe(`${PART_ID_DOC}; or drawing_id`),
  drawing_id: z.string().uuid().optional().describe("drawing_id from make_drawing; or part_id"),
};

function query(part_id?: number, drawing_id?: string): string {
  if (part_id !== undefined && drawing_id === undefined) return `part_id=${part_id}`;
  if (drawing_id !== undefined && part_id === undefined) return `drawing_id=${drawing_id}`;
  throw new Error("give part_id or drawing_id, not both and not neither");
}

/** A decision's reason: required, and more than whitespace. */
export const reasonArg = z
  .string()
  .refine((s) => s.trim().length > 0, { message: "say why: a decision is recorded with its reason" })
  .describe("why -- refused without one");

export function registerGuidanceTools(server: ToolHost): void {
  server.tool(
    "guidance_status",
    "WHERE THE WORK STANDS against the engineering rulebook, in under 1,000 tokens: open " +
      "rules by grade (stop / ask / reason / nudge / inform), those waiting on the engineer, " +
      "the top three, the next calls, and for a sheet its soundness, completeness and fill. " +
      "Cheap enough to call after every step.",
    target,
    async ({ part_id, drawing_id }) => {
      try {
        return ok(await api("GET", `/api/guidance/status?${query(part_id, drawing_id)}`));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "guidance_review",
    "EVERY OPEN RULE on a part or sheet in full: grade, sentence, why, the standards it rests " +
      "on (draft rules marked *) and the calls that resolve it.",
    target,
    async ({ part_id, drawing_id }) => {
      try {
        const r = await api("GET", `/api/guidance/review?${query(part_id, drawing_id)}`);
        if (r?.guidance_unavailable) return ok(r);
        return ok({
          rules: rulesLines({ version: r?.rulebook_version, opened: r?.verdicts ?? [], closed: [], regraded: [] }),
          next: nextLines(r?.next),
          sheet: r?.sheet ?? null,
          verdicts: r?.verdicts ?? [],
        });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "guidance_decide",
    "SAY what a part does (function), how it is made (process: cnc_3_axis, cnc_turning, " +
      "sheet_metal, casting, fdm, injection_molding), what it mates with (mating_faces), or " +
      "which face a datum is on (datum: {label, face_id}) -- WITH THE REASON. Recorded as the " +
      "reading of the part (never as a fact about it); answers the rules it opened or closed " +
      "and the next calls.",
    {
      part_id: z.number().int().describe(PART_ID_DOC),
      topic: z.enum(["function", "process", "mating_faces", "datum"]).describe("what is decided"),
      // Required (the route refuses a decision without one): `z.any()` would
      // make it optional, so a present, non-null value is checked here.
      value: z
        .custom<unknown>((v) => v !== undefined && v !== null, { message: "give the decision's value" })
        .describe("the decision: words, a process tag, or a datum {label, face_id}"),
      reason: reasonArg,
    },
    async ({ part_id, topic, value, reason }) => {
      try {
        // Refused here as well as by the schema and the route: a decision is
        // never sent without its reason.
        if (typeof reason !== "string" || reason.trim().length === 0) {
          throw new Error("say why: a decision is recorded with its reason");
        }
        const r = await api("POST", "/api/guidance/decisions", { part_id, topic, value, reason });
        const d = r?.verdicts_delta ?? {};
        return ok({
          recorded: r?.recorded ?? false,
          ...(r?.reason ? { reason: r.reason } : {}),
          rules: rulesLines({ version: null, opened: d.opened ?? [], closed: d.closed ?? [], regraded: d.regraded ?? [] }),
          next: nextLines(r?.next),
        });
      } catch (e) {
        return fail(e);
      }
    },
  );
}

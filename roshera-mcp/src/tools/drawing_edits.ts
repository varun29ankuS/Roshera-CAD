/**
 * Several sheet edits as one (POST /api/drawings/{id}/edits, api-server
 * drawing_dimensions.rs): planned in order on a copy of the sheet, judged by
 * what they come to, recorded as one undoable event -- or, as a preview,
 * shown and not made.
 *
 * Each edit is an ordinary drawing tool with its own arguments. The tool
 * reads and checks them as always; the call it would send is held and goes
 * into the batch, so there is no second description of any edit here.
 */

import type { ToolHost, ToolTable } from "../registry.js";
import { z } from "zod";
import { api, fail, holdCalls } from "../core.js";
import { validateOp } from "../metatools.js";
import { deltaReport } from "../drawing_delta.js";
import { changeAnswer } from "./drawing_dimensions.js";

/** The tools whose change a batch makes. */
const BATCHED = [
  "drawing_move_dimension",
  "drawing_align",
  "drawing_move_view",
  "drawing_reattach_leader",
  "drawing_remove_view",
  "drawing_remove_dimension",
  "drawing_add_view",
  "drawing_add_dimension",
  "drawing_add_dimension_group",
  "drawing_reattach_dimension",
  "drawing_delete_added_dimension",
  "drawing_restore_dimension",
  "drawing_restyle_dimensions",
  "drawing_count_dimensions",
  "drawing_notes",
] as const;

export function registerDrawingEditsTool(server: ToolHost, table: ToolTable): void {
  server.tool(
    "drawing_edits",
    "PREVIEW OR MAKE SEVERAL SHEET EDITS AS ONE: each edit is a drawing tool and its arguments, " +
      "planned in order on the sheet the ones before it leave. preview=true answers a picture " +
      "of the sheet they come to and its delta, and changes nothing; preview=false makes all " +
      "of them or none, as one undo step. Only the end result is judged, so edits that are " +
      "right together need not be right one by one. Of drawing_add_view, a section, detail or " +
      "square_to view.",
    {
      drawing_id: z.string().uuid().describe("drawing_id from make_drawing"),
      edits: z
        .array(
          z.object({
            tool: z.enum(BATCHED).describe("the tool that makes this edit"),
            args: z.record(z.any()).describe("its arguments, without drawing_id"),
          }),
        )
        .min(1)
        .max(40)
        .describe("the edits, in order"),
      preview: z.boolean().describe("true: show them only; false: make them"),
    },
    async ({ drawing_id, edits, preview }) => {
      try {
        const calls = [];
        for (const [i, { tool, args }] of edits.entries()) {
          const { entry, parsed } = await validateOp(table, tool, { ...args, drawing_id });
          const run = entry.raw;
          if (!run) return fail(new Error(`edit ${i + 1}: ${tool} cannot be batched`));
          const { result, calls: held } = await holdCalls(async () => run(parsed));
          if (held.length !== 1) {
            const said = result?.structuredContent?.reason ?? result?.content?.[0]?.text;
            return fail(new Error(`edit ${i + 1} (${tool}): ${said ?? "it asks for no change"}; nothing was changed`));
          }
          const { method, path, body } = held[0];
          calls.push({ method, path: path.replace(`/api/drawings/${drawing_id}/`, ""), body });
        }
        const r = await api("POST", `/api/drawings/${drawing_id}/edits`, { edits: calls, preview }, 180_000);
        if (!preview) return changeAnswer(drawing_id, r);
        const { warning, delta } = deltaReport(r);
        const seen = {
          warning,
          drawing_id,
          preview: true,
          would: r?.would ?? null,
          certificate: r?.feedback ?? null,
          delta,
          note: "nothing was changed; send the same edits with preview=false to make them",
        };
        return {
          content: [
            { type: "image" as const, data: r?.png_base64, mimeType: "image/png" },
            { type: "text" as const, text: JSON.stringify(seen, null, 2) },
          ],
          structuredContent: seen,
        };
      } catch (e) {
        return fail(e);
      }
    },
  );
}

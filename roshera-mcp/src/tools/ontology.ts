/**
 * The ontology, as tools (spec 2026-11-30 drawing-agent-toolkit, section 3).
 *
 * Exact lookups in Roshera's ontology graph -- the Omnigraph sidecar
 * api-server reads (roshera-backend/api-server/ontology, started by
 * roshera-backend/scripts/ontology.ps1):
 *
 *   ontology_resolve    GET /api/ontology/resolve?word=&domain=
 *   ontology_issue_fix  GET /api/ontology/issue-fix?kind=
 *
 * No ranking and no guess: a word has a meaning in a domain or it has none,
 * an issue kind has fixing tools or it has none. When the sidecar is not
 * running the backend refuses typed (`ontology_unavailable`, naming the URL)
 * and the tool passes that refusal on; there is no fallback answer.
 */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail } from "../core.js";

const DOMAINS = [
  "core",
  "sketch",
  "assembly",
  "drawing",
  "analysis",
  "simulate",
  "labels",
  "timeline",
  "meta",
] as const;

export function registerOntologyTools(server: ToolHost): void {
  // ── ontology_resolve ───────────────────────────────────────────────────
  server.tool(
    "ontology_resolve",
    "WHAT A WORD MEANS IN A DOMAIN, from the ontology graph: the one tool a bare " +
      "verb is there ('export' in drawing -> drawing_export_sheet), the concepts the " +
      "word names ('datum' in drawing -> Datum) and the tools acting on them. No " +
      "domain: every domain the word has a meaning in. Exact lookups; refused " +
      "typed when the ontology server is not running.",
    {
      word: z.string().min(1).max(64).describe("one word, e.g. 'datum', 'export', 'pin'"),
      domain: z
        .enum(DOMAINS)
        .optional()
        .describe("the domain (bench) to read it in; omit to list every sense"),
    },
    async ({ word, domain }) => {
      try {
        const q = new URLSearchParams({ word });
        if (domain) q.set("domain", domain);
        return ok(await api("GET", `/api/ontology/resolve?${q.toString()}`));
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── ontology_issue_fix ─────────────────────────────────────────────────
  server.tool(
    "ontology_issue_fix",
    "ISSUE KIND -> REMEDY, from the ontology graph: a kind the drawing quality " +
      "check reports (dimension_label_collision, redundant_dimension, " +
      "hole_table_collision, ...) -> its meaning and the remedying tools, or " +
      "none. Refused typed when the ontology server is not running.",
    {
      kind: z.string().min(1).max(64).describe("an issue kind, e.g. 'redundant_dimension'"),
    },
    async ({ kind }) => {
      try {
        const q = new URLSearchParams({ kind });
        return ok(await api("GET", `/api/ontology/issue-fix?${q.toString()}`));
      } catch (e) {
        return fail(e);
      }
    },
  );
}

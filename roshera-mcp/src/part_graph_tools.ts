/**
 * The part graph (vault spec 2026-12-07-part-graph-design.md): the TARGET a
 * part must meet, node by node, and the graph the kernel measures against it
 * after every call.
 *
 *   part_target_declare  POST /api/part-graph/target/declare
 *   part_target_amend    POST /api/part-graph/target/amend
 *   part_node_begin      (session) every call is made for this node
 *   part_node_complete   POST /api/part-graph/node/complete
 *   part_graph           GET  /api/part-graph
 *
 * A person approves the target (and waives a node) in the app, logged in:
 * approval and waiver are deliberately NOT tools (D7). Non-resident: found
 * through find_tool, never in the resident surface.
 */

import type { ToolHost } from "./registry.js";
import { z } from "zod";
import { api, ok, fail, setActiveNode, getActiveNode } from "./core.js";

const solidId = z
  .number()
  .int()
  .optional()
  .describe("only outside a part document: the solid the target belongs to");

const nodeSchema = z
  .record(z.unknown())
  .describe(
    "a target node: {id, name, kind, parameters{name: {tol, unit}}, placement[{reference, axis, value}], " +
      "relations[], requirements[], intent{text, source}}",
  );

export function registerPartGraphTools(server: ToolHost): void {
  server.tool(
    "part_target_declare",
    "DECLARE what the part must be, before building it: each feature node with its sizes and " +
      "tolerances, its placement from datums or other nodes, relations and intent. Answers the " +
      "target certificate (degrees of freedom left, issues in words) and the target hash a person " +
      "approves in the app before anything is built.",
    {
      nodes: z.array(nodeSchema).min(1).describe("the nodes, ids T1, T2, ..."),
      datums: z.array(z.string()).optional().describe("datum labels the nodes are placed from"),
      solid_id: solidId,
    },
    async ({ nodes, datums, solid_id }) => {
      try {
        return ok(await api("POST", "/api/part-graph/target/declare", { nodes, datums: datums ?? [], solid_id }));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "part_target_amend",
    "AMEND one target node (whole-node replacement, or a new node) WITH THE REASON. Voids the " +
      "person's approval: it must be approved again before building continues.",
    {
      node: nodeSchema,
      reason: z.string().min(1).describe("why the target changes -- refused without one"),
      solid_id: solidId,
    },
    async ({ node, reason, solid_id }) => {
      try {
        return ok(await api("POST", "/api/part-graph/target/amend", { node, reason, solid_id }));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "part_node_begin",
    "BEGIN building a target node: every following call is made for it (X-Roshera-Node) until " +
      "part_node_complete. Required on a part whose target is approved.",
    { node: z.string().min(1).describe("the node id, e.g. T2") },
    async ({ node }) => {
      try {
        setActiveNode(node);
        return ok({ building: getActiveNode() });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "part_node_complete",
    "END a node's build: the kernel measures it now against its target and answers the graph's " +
      "delta (status, measured checks, what is ready next, unplanned geometry).",
    { node: z.string().min(1).describe("the node id"), solid_id: solidId },
    async ({ node, solid_id }) => {
      try {
        const r = await api("POST", "/api/part-graph/node/complete", { node, solid_id });
        if (getActiveNode() === node) setActiveNode(null);
        return ok(r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "part_graph",
    "THE PART GRAPH: every target node with its status and measured checks, progress, what is " +
      "ready, unplanned geometry, what is still to do, and the graph hash.",
    { solid_id: solidId },
    async ({ solid_id }) => {
      try {
        const q = solid_id === undefined ? "" : `?solid_id=${solid_id}`;
        return ok(await api("GET", `/api/part-graph${q}`));
      } catch (e) {
        return fail(e);
      }
    },
  );
}

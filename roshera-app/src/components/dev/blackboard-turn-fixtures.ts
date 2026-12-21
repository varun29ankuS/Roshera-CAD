/**
 * One modelling turn for the Blackboard fixtures gallery (#/blackboard-fixtures)
 * and the board's tests: a 120 x 80 x 16 mm plate, four counterbored M8 holes,
 * a fillet refused and re-done, the certificate, the part and a question.
 *
 * DEV FIXTURE ONLY -- illustrative numbers, never shipped as data. Two forms of
 * the same turn:
 *   - PLATE_TURN_RECORDED: the lines exactly as an older board stored them
 *     (kernel echoes, prose, cards), captured from the B0 study's notebook.
 *     Stored lines are records: the board must keep rendering this shape.
 *   - PLATE_TURN_STEPS: the same work written with one ```roshera:step``` row
 *     per operation (round B1), the kernel echoes still arriving between them.
 * Relative imports only, so node's test runner can read it.
 */

export interface FixtureLine {
  id: string
  author: 'user' | 'agent' | 'system'
  text: string
}

/** The plate turn as stored before step rows existed. */
export const PLATE_TURN_RECORDED: readonly FixtureLine[] = [
  { id: "old-x7-1", author: "user", text: "Make a 120 × 80 × 16 mm mounting plate with four counterbored M8 holes on a 100 × 60 pattern, and round the corners." },
  { id: "old-x8-2", author: "agent", text: "Sizing the counterbores before cutting. An M8 socket-head cap screw (ISO 4762) has a head of $d_k = 13\\ \\mathrm{mm}$ and $k = 8\\ \\mathrm{mm}$, so I take a counterbore of $\\varnothing 15 \\times 8.6$ mm, which leaves $t = 16 - 8.6 = 7.4\\ \\mathrm{mm}$ of seat under the head. The hole pattern sits $(120 - 100)/2 = 10$ mm and $(80 - 60)/2 = 10$ mm in from the edges, so the edge distance is $10 - 7.5 = 2.5$ mm to the counterbore wall. That is thin but acceptable for a plate that is not loaded in bearing at the edge; I am noting it rather than moving the pattern, since the pattern was given." },
  { id: "old-x8-3", author: "system", text: "Created **Plate** — 120 × 80 × 16 mm · volume 153600 mm³" },
  { id: "old-x8-4", author: "system", text: "Created **cbore 1/4** — 15 × 15 × 16 mm" },
  { id: "old-x8-5", author: "system", text: "Created **cbore 2/4** — 15 × 15 × 16 mm" },
  { id: "old-x8-6", author: "system", text: "Created **cbore 3/4** — 15 × 15 × 16 mm" },
  { id: "old-x8-7", author: "system", text: "Created **cbore 4/4** — 15 × 15 × 16 mm" },
  { id: "old-x9-8", author: "system", text: "Created **Difference 6** — 120 × 80 × 16 mm · volume 145196 mm³" },
  { id: "old-x9-9", author: "agent", text: "```roshera:refusal\n{\n  \"reason\": \"blend failed: requested radius 6 mm exceeds the local curvature limit at edge 23 (r_max = 4.2 mm)\",\n  \"subject\": \"blend on the bore rim\",\n  \"source\": \"kernel\",\n  \"error_code\": \"blend_failed\",\n  \"retryable\": false,\n  \"hint\": \"requested radius 6mm exceeds the local curvature limit at edge 23 — retry with radius ≤ 4.2mm (r_max), or pass edge_ids to blend only the edges that fit at the larger radius.\",\n  \"options\": [\n    \"Re-issue with radius ≤ 4.2 mm\",\n    \"Pass edge_ids to blend only the edges that fit at 6 mm\"\n  ]\n}\n```" },
  { id: "old-x9-10", author: "agent", text: "The rim fillet at 6 mm was refused: the kernel's limit at that rim is $r_{max} = 4.2$ mm. I re-issued it at $r = 4$ mm, under the limit, and added R5 on the four vertical corners. Running the full certificate next." },
  { id: "old-x9-11", author: "system", text: "Created **Fillet 7** — 120 × 80 × 16 mm · volume 144853 mm³" },
  { id: "old-x9-12", author: "agent", text: "```roshera:soundness\n{\n  \"part\": \"Plate\",\n  \"sound\": true,\n  \"brep_valid\": true,\n  \"watertight\": true,\n  \"manifold\": true,\n  \"self_intersection_free\": true,\n  \"construction_consistent\": true,\n  \"labels_consistent\": true,\n  \"tessellation_clean\": true,\n  \"mesh_quality_clean\": true,\n  \"eyes_consistent\": true,\n  \"euler_characteristic\": -6,\n  \"open_edges\": 0,\n  \"nonmanifold_edges\": 0,\n  \"face_count\": 26,\n  \"volume\": 144853\n}\n```" },
  { id: "old-x9-13", author: "agent", text: "```roshera:part\n{\n  \"part\": \"Plate\",\n  \"part_id\": 3,\n  \"dimensions_world\": [\n    120,\n    80,\n    16\n  ],\n  \"volume\": 144853,\n  \"surface_area\": 25310,\n  \"mass\": 1.137,\n  \"material\": {\n    \"name\": \"Steel\",\n    \"density\": 7850\n  },\n  \"sound\": true,\n  \"note\": \"Mass at $\\\\rho = 7850\\\\ \\\\mathrm{kg/m^3}$, the house default steel.\"\n}\n```" },
  { id: "old-x9-14", author: "agent", text: "```roshera:choices\nquestion: Which clearance class for the M8 holes?\noptions:\n  - value: close\n    label: Close (H12) - 9.0 mm\n    detail: tighter location, less assembly slop\n  - value: medium\n    label: Medium (H13) - 10.0 mm\n    detail: the usual default for bolted joints\n  - value: free\n    label: Free (H14) - 10.5 mm\n    detail: easiest assembly, most lateral play\n```" },
]

/** The same turn with one step row per operation; the kernel echoes still arrive in between. */
export const PLATE_TURN_STEPS: readonly FixtureLine[] = [
  { id: "new-1", author: "user", text: "Make a 120 × 80 × 16 mm mounting plate with four counterbored M8 holes on a 100 × 60 pattern, and round the corners." },
  { id: "new-2", author: "agent", text: "Counterbores sized for M8 socket-head screws (ISO 4762): $\\varnothing 15 \\times 8.6$ deep, leaving $t = 7.4$ mm under the head. The counterbore wall is 2.5 mm from the plate edge: thin, but the pattern was given, so I kept it.\n\nAn M8 socket-head cap screw has a head of $d_k = 13\\ \\mathrm{mm}$ and $k = 8\\ \\mathrm{mm}$, so the counterbore is $\\varnothing 15 \\times 8.6$ mm and the seat is $t = 16 - 8.6 = 7.4\\ \\mathrm{mm}$. The pattern sits $(120 - 100)/2 = 10$ mm and $(80 - 60)/2 = 10$ mm in from the edges, so the edge distance is $10 - 7.5 = 2.5$ mm to the counterbore wall." },
  { id: "new-3", author: "system", text: "Created **Plate** — 120 × 80 × 16 mm · volume 153600 mm³" },
  { id: "new-4", author: "agent", text: "```roshera:step\n{\"op\": \"box\", \"title\": \"Plate block\", \"value\": \"120 × 80 × 16\", \"status\": \"done\", \"part_id\": 3}\n```" },
  { id: "new-5", author: "system", text: "Created **cbore 1/4** — 15 × 15 × 16 mm" },
  { id: "new-6", author: "system", text: "Created **cbore 2/4** — 15 × 15 × 16 mm" },
  { id: "new-7", author: "system", text: "Created **cbore 3/4** — 15 × 15 × 16 mm" },
  { id: "new-8", author: "system", text: "Created **cbore 4/4** — 15 × 15 × 16 mm" },
  { id: "new-9", author: "system", text: "Created **Difference 6** — 120 × 80 × 16 mm · volume 145196 mm³" },
  { id: "new-10", author: "agent", text: "```roshera:step\n{\"op\": \"hole\", \"title\": \"Hole ×4 counterbored M8\", \"value\": \"Ø15 × 8.6\", \"status\": \"done\", \"detail\": \"4 holes at ±50, ±30 mm: through Ø10, counterbore Ø15 × 8.6.\\nVolume 153 600 → 145 196 mm³.\", \"part_id\": 3}\n```" },
  { id: "new-11", author: "agent", text: "```roshera:step\n{\"op\": \"fillet\", \"title\": \"Fillet 4 bore rims\", \"value\": \"R6\", \"status\": \"refused\", \"reason\": \"R6 is above the 4.2 mm limit at the rim.\", \"detail\": \"blend failed: requested radius 6 mm exceeds the local curvature limit at edge 23 (r_max = 4.2 mm)\\nNext: re-issue with radius ≤ 4.2 mm, or fillet only the edges that fit at 6 mm.\\nblend_failed · not retryable as is\"}\n```" },
  { id: "new-12", author: "system", text: "Created **Fillet 7** — 120 × 80 × 16 mm · volume 144853 mm³" },
  { id: "new-13", author: "agent", text: "```roshera:step\n{\"op\": \"fillet\", \"title\": \"Fillet 4 bore rims\", \"value\": \"R4\", \"status\": \"done\", \"part_id\": 3}\n```" },
  { id: "new-14", author: "agent", text: "```roshera:step\n{\"op\": \"fillet\", \"title\": \"Fillet 4 corners\", \"value\": \"R5\", \"status\": \"done\", \"part_id\": 3}\n```" },
  { id: "new-15", author: "agent", text: "```roshera:step\n{\"op\": \"sketch\", \"title\": \"Sketch slot profile on top face\", \"value\": \"2 DOF free\", \"status\": \"unsure\", \"reason\": \"The sketch is not fully fixed: 2 degrees of freedom remain.\", \"sequence\": 9}\n```" },
  { id: "new-16", author: "agent", text: "```roshera:soundness\n{\n  \"part\": \"Plate\",\n  \"sound\": true,\n  \"brep_valid\": true,\n  \"watertight\": true,\n  \"manifold\": true,\n  \"self_intersection_free\": true,\n  \"construction_consistent\": true,\n  \"labels_consistent\": true,\n  \"tessellation_clean\": true,\n  \"mesh_quality_clean\": true,\n  \"eyes_consistent\": true,\n  \"euler_characteristic\": -6,\n  \"open_edges\": 0,\n  \"nonmanifold_edges\": 0,\n  \"face_count\": 26,\n  \"volume\": 144853\n}\n```" },
  { id: "new-17", author: "agent", text: "```roshera:part\n{\n  \"part\": \"Plate\",\n  \"part_id\": 3,\n  \"dimensions_world\": [\n    120,\n    80,\n    16\n  ],\n  \"volume\": 144853,\n  \"surface_area\": 25310,\n  \"mass\": 1.137,\n  \"material\": {\n    \"name\": \"Steel\",\n    \"density\": 7850\n  },\n  \"sound\": true,\n  \"note\": \"Mass at $\\\\rho = 7850\\\\ \\\\mathrm{kg/m^3}$, the house default steel.\"\n}\n```" },
  { id: "new-18", author: "agent", text: "```roshera:choices\nquestion: Which clearance class for the M8 holes?\noptions:\n  - value: close\n    label: Close (H12) - 9.0 mm\n    detail: tighter location, less assembly slop\n  - value: medium\n    label: Medium (H13) - 10.0 mm\n    detail: the usual default for bolted joints\n  - value: free\n    label: Free (H14) - 10.5 mm\n    detail: easiest assembly, most lateral play\n```" },
]

/**
 * The plate turn with a plan line (round B3): the agent states its plan as one
 * ```roshera:plan``` line, then the server writes one step row per operation
 * as each one returns (the rows' words are the MCP's own, `step_rows.ts`).
 * `PLAN_STAGES` cuts it at the four moments of states.html part 2:
 *   a -- the plan is stated;  b -- mid-way, the R6 fillet next;
 *   c -- R6 refused and re-run at R4, the corners next;  d -- finished, waiting on you.
 */
export const PLATE_PLAN = {
  steps: [
    { op: 'box', title: 'Plate block', value: '120 × 80 × 16' },
    { op: 'hole', title: 'Hole ×4 counterbored M8', value: 'Ø15 × 8.6' },
    { op: 'fillet', title: 'Fillet 4 bore rims', value: 'R6' },
    { op: 'fillet', title: 'Fillet 4 corners', value: 'R5' },
    { op: 'check', title: 'Check closed solid' },
    { op: 'ask', title: 'Ask clearance class, M8 holes' },
  ],
}

const fence = (kind: string, body: unknown) => '```roshera:' + kind + '\n' + JSON.stringify(body) + '\n```'

export const PLATE_TURN_PLAN: readonly FixtureLine[] = [
  { id: 'plan-1', author: 'user', text: PLATE_TURN_STEPS[0].text },
  {
    id: 'plan-2',
    author: 'agent',
    text:
      'Plan: the plate, four counterbored M8 holes, round the bore rims and the corners, check it, then one question for you.\n\n' +
      'Counterbores sized for M8 socket-head screws (ISO 4762): $\\varnothing 15 \\times 8.6$ deep, leaving $t = 7.4$ mm under the head.\n\n' +
      fence('plan', PLATE_PLAN),
  },
  { id: 'plan-3', author: 'system', text: 'Created **Plate** — 120 × 80 × 16 mm · volume 153600 mm³' },
  { id: 'plan-4', author: 'agent', text: fence('step', { op: 'box', title: 'Box', value: '120 × 80 × 16', status: 'done', part_id: 3 }) },
  { id: 'plan-5', author: 'system', text: 'Created **Difference 6** — 120 × 80 × 16 mm · volume 145196 mm³' },
  {
    id: 'plan-6',
    author: 'agent',
    text: fence('step', { op: 'hole', title: 'Hole ×4', value: 'Ø15', status: 'done', detail: 'Counterbore Ø15 × 8.6, through Ø10, at ±50, ±30 mm.', part_id: 3 }),
  },
  {
    id: 'plan-7',
    author: 'agent',
    text: fence('step', {
      op: 'fillet',
      title: 'Fillet 4 edges',
      value: 'R6',
      status: 'refused',
      reason: 'Requested radius 6 mm exceeds the local curvature limit at edge 23 (r_max = 4.2 mm).',
      detail: 'Code: `blend_failed`\nHint: retry with radius ≤ 4.2mm (r_max), or pass edge_ids to blend only the edges that fit at the larger radius.',
    }),
  },
  { id: 'plan-8', author: 'system', text: 'Created **Fillet 7** — 120 × 80 × 16 mm · volume 144853 mm³' },
  { id: 'plan-9', author: 'agent', text: fence('step', { op: 'fillet', title: 'Fillet 4 edges', value: 'R4', status: 'done', part_id: 3 }) },
  { id: 'plan-10', author: 'agent', text: fence('step', { op: 'fillet', title: 'Fillet 4 edges', value: 'R5', status: 'done', part_id: 3 }) },
  { id: 'plan-11', author: 'agent', text: PLATE_TURN_STEPS[15].text },
  { id: 'plan-12', author: 'agent', text: PLATE_TURN_STEPS[17].text },
]

/** How many lines of PLATE_TURN_PLAN each stage shows, and whether the turn is still running. */
export const PLAN_STAGES = {
  a: { lines: 2, live: true },
  b: { lines: 6, live: true },
  c: { lines: 9, live: true },
  d: { lines: 12, live: false },
} as const

/**
 * TYPED BLACKBOARD CARDS
 * ======================
 * The agent's most valuable outputs are structured — a soundness certificate,
 * a DFM rule verdict, a GD&T feature control frame with its certified verdict,
 * a typed refusal, a merge result with conflict witnesses. Flattened into
 * prose they lose exactly what makes them verifiable, so a Blackboard line can
 * embed them as a fenced block the renderer turns into a typed card:
 *
 * ```roshera:dfm
 * { "rule": "fdm.min_wall", "verdict": { ... }, "provenance": { ... } }
 * ```
 *
 * The fence convention keeps cards inside the editable-line model: the raw
 * JSON is the line's source (visible and editable in the textarea), the card
 * is its rendering — the same relationship markdown already has. A payload
 * that fails validation renders as the raw fence, never a half-card: an
 * honest fallback over a fabricated rendering.
 *
 * # Payload provenance — read from the real wire shapes, not invented
 * - `roshera:dfm`      → a `DfmReport` or one `RuleVerdict`, verbatim (geometry-engine/src/dfm/
 *   report.rs: `Verdict`, `DfmValue`, `Derivation`, `DfmBound`,
 *   `UnverifiableReason`; provenance.rs: `RuleProvenance`). serde tagging is
 *   `#[serde(tag = "kind", rename_all = "snake_case")]` throughout.
 * - `roshera:fcf`      → the gdt verdict fields the MCP layer reads
 *   (roshera-mcp/src/tools/gdt.ts: `characteristic`, `tolerance_mm`,
 *   `tolerance_label`, `datum_statuses[].label`, `conforms`, `measured_mm`,
 *   `measured_label`, `fit_residual_mm`, `reason`, `frame.origin`,
 *   `frame.derivation`), wrapped in an authoring envelope that can also
 *   express what the kernel schema deliberately CANNOT (modifiers, the
 *   non-certified characteristics) — which is precisely what makes such a
 *   frame design intent rather than a certificate.
 * - `roshera:merge`    → `MergeView` verbatim (api-server/src/branches.rs:
 *   `ConflictView`, `ConflictWitnessView`, `MergeStatisticsView`).
 * - `roshera:soundness`→ the perception/certificate projection the MCP layer
 *   already builds (roshera-mcp/src/core.ts: `sound`, `brep_valid`,
 *   `watertight`, `manifold`, `shells_outward`, `self_intersection_free`,
 *   `construction_consistent`, `labels_consistent`, `tessellation_clean`,
 *   `mesh_quality_clean`, `euler_characteristic`, `eyes_consistent`,
 *   `topology_consistent` + `topology` (B-Rep and mesh Betti numbers), `open_edges`, `nonmanifold_edges`, `face_count`, `volume`, `errors`) —
 *   tri-state per invariant: true / false / null-means-not-run; the
 *   consistency conjuncts arrive as consistent / inconsistent / not_applicable.
 * - `roshera:refusal`  → the refusal wire the backend already speaks: a
 *   verbatim `reason` (never paraphrased — gdt.ts surfaces it as
 *   `REFUSED: <msg>`), plus optional next actions. The catalog body's
 *   `error`, the timeline routes' `message` and the MCP `refused: <body>`
 *   wrapper are accepted as documented aliases (`liftRefusalAliases`). A refusal is a
 *   RESULT, not an error. When the refusal rode the backend's structured
 *   error catalog (`api-server/src/error_catalog.rs` — `{ error_code,
 *   retryable, hint? }`, the same fields the MCP layer's `fail()` already
 *   forwards as `structuredContent`), those typed fields are carried too —
 *   optional, so a hand-authored refusal without them still validates.
 * - `roshera:choices`  → NOT a kernel wire type — an authoring convention
 *   (`.goosehints`, "When you need the human to choose between discrete
 *   options") the agent uses to ask a genuinely closed-set question as
 *   clickable buttons instead of prose the user has to retype. YAML, not
 *   JSON (the block is hand-authored by the agent, and YAML is what
 *   `.goosehints` specifies). `selected` is added by the UI, never by the
 *   agent, once the user has answered — it makes the board a record rather
 *   than a still-open question. There is deliberately NO prose-parsing
 *   fallback: an invalid block renders as raw text, never guessed buttons.
 * - `roshera:part` / `roshera:sheet` / `roshera:measures` → SUMMARY cards
 *   for the three most common results (what was built, whether the sheet
 *   is ready, a set of measured values). Authoring envelopes like `fcf`,
 *   but every field is named after the wire field it is copied from (see
 *   each schema). Never probed against raw tool output: they are written
 *   by the agent on purpose, not sniffed.
 * - `roshera:concept`  → NOT a kernel wire type and NOT a result: a set of up
 *   to three design CONCEPTS (concept-recipe.ts) the agent proposes before
 *   it builds. A concept is a proposal, never a verdict — it carries no
 *   soundness, colours no marker, and every number on it is an estimate.
 *   Like the summary cards it is authored on purpose, never probed.
 *
 * Envelope fields beyond the wire payloads (`unit`, `note`, `standard`,
 * `options`, `part`) are authoring annotations — presentation the agent adds,
 * clearly separated from what the kernel asserted.
 */

import { z } from 'zod'
import { parse as parseYaml } from 'yaml'
import { conceptSetSchema, type ConceptSet } from './concept-recipe.ts'

// ── DFM (geometry-engine/src/dfm/report.rs) ───────────────────────────

const dfmDerivationSchema = z.discriminatedUnion('kind', [
  z
    .object({
      kind: z.literal('analytic'),
      surface_type: z.string(),
      method: z.string(),
    })
    .passthrough(),
  z
    .object({
      kind: z.literal('bounded_analytic'),
      method: z.string(),
      refinement_depth: z.number().int().nonnegative(),
      converged: z.boolean(),
    })
    .passthrough(),
])

const dfmBoundSchema = z.object({ lo: z.number(), hi: z.number() })

const dfmValueSchema = z.object({
  value: z.number(),
  derivation: dfmDerivationSchema,
  bound: dfmBoundSchema.optional(),
})

const unverifiableReasonSchema = z.discriminatedUnion('kind', [
  z
    .object({
      kind: z.literal('unsupported_surface'),
      surface_type: z.string(),
      analyzer: z.string(),
    })
    .passthrough(),
  z.object({ kind: z.literal('unsound_precondition'), detail: z.string() }).passthrough(),
  z.object({ kind: z.literal('unsupported_topology'), detail: z.string() }).passthrough(),
  z
    .object({
      kind: z.literal('bound_not_separating'),
      lo: z.number(),
      hi: z.number(),
      limit: z.number(),
      refinement_depth: z.number().int().nonnegative(),
      converged: z.boolean(),
    })
    .passthrough(),
])

const dfmVerdictSchema = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('pass'), margin: dfmValueSchema }).passthrough(),
  z
    .object({
      kind: z.literal('violation'),
      witnesses: z.array(z.number().int()),
      measured: dfmValueSchema,
      limit: dfmValueSchema,
    })
    .passthrough(),
  z
    .object({
      kind: z.literal('unverifiable'),
      regions: z.array(z.number().int()),
      reason: unverifiableReasonSchema,
    })
    .passthrough(),
  z.object({ kind: z.literal('not_applicable'), reason: z.string() }).passthrough(),
])

/** `FeatureRow`: one hole, corner, wall or face a rule measured. */
const dfmFeatureRowSchema = z
  .object({
    faces: z.array(z.number().int()),
    value: z.number(),
    limit: z.number(),
    verdict: z.enum(['pass', 'violation']),
    method: z.string().optional(),
    bound: dfmBoundSchema.optional(),
    at_least: z.boolean().optional(),
  })
  .passthrough()

/** What a `RuleVerdict` lists under its verdict (absent on older reports). */
const dfmRowFields = {
  features: z.array(dfmFeatureRowSchema).optional(),
  refused: z
    .array(z.object({ faces: z.array(z.number().int()), reason: unverifiableReasonSchema }).passthrough())
    .optional(),
}

const ruleProvenanceSchema = z.discriminatedUnion('kind', [
  z
    .object({
      kind: z.literal('standard'),
      body: z.string(),
      designation: z.string(),
      edition: z.string(),
      clause: z.string().optional(),
    })
    .passthrough(),
  z.object({ kind: z.literal('handbook'), citation: z.string() }).passthrough(),
  z.object({ kind: z.literal('material_datasheet'), source: z.string() }).passthrough(),
  z.object({ kind: z.literal('shop_practice'), note: z.string() }).passthrough(),
])

/** `RuleVerdict` verbatim + authoring annotations (`unit`, `note`). */
const dfmRuleCardSchema = z.object({
  rule: z.string(),
  verdict: dfmVerdictSchema,
  provenance: ruleProvenanceSchema,
  ...dfmRowFields,
  /** Authoring annotation: display unit for the rule's values ("mm", "°").
   *  NOT a kernel field — the pack defines each rule's domain. */
  unit: z.string().optional(),
  note: z.string().optional(),
})

/** `DfmSummary` (report.rs): the pack-level fold. Inconclusive is never a pass. */
const dfmSummarySchema = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('pass') }).passthrough(),
  z.object({ kind: z.literal('violations'), count: z.number().int().nonnegative() }).passthrough(),
  z.object({ kind: z.literal('inconclusive'), unverifiable: z.number().int().nonnegative() }).passthrough(),
])

/** `DfmReport` verbatim — what dfm_check returns and the agent forwards. */
const dfmReportCardSchema = z.object({
  pack: z.string(),
  /** `PackParams`, tagged by `pack`; echoed, not interpreted here. */
  params: z.object({ pack: z.string() }).passthrough(),
  verdicts: z.array(
    z
      .object({ rule: z.string(), verdict: dfmVerdictSchema, provenance: ruleProvenanceSchema, ...dfmRowFields })
      .passthrough(),
  ),
  summary: dfmSummarySchema,
  note: z.string().optional(),
})

/** A `roshera:dfm` fence carries either a whole `DfmReport` or one `RuleVerdict`. */
export const dfmCardSchema = z.union([dfmReportCardSchema, dfmRuleCardSchema])

export type DfmCard = z.infer<typeof dfmCardSchema>
export type DfmRuleCard = z.infer<typeof dfmRuleCardSchema>
export type DfmReportCard = z.infer<typeof dfmReportCardSchema>
export type DfmCardSummary = z.infer<typeof dfmSummarySchema>

export function isDfmReport(card: DfmCard): card is DfmReportCard {
  return 'verdicts' in card
}
export type DfmCardVerdict = z.infer<typeof dfmVerdictSchema>
export type DfmCardValue = z.infer<typeof dfmValueSchema>
export type DfmUnverifiableReason = z.infer<typeof unverifiableReasonSchema>
export type DfmRuleProvenance = z.infer<typeof ruleProvenanceSchema>

// ── GD&T FCF (roshera-mcp/src/tools/gdt.ts wire fields) ───────────────

const gdtDatumStatusSchema = z
  .object({
    label: z.string(),
    // gdt.ts `compactDatum` reads resolution.status: 'live' | 'dangling'
    status: z.string().optional(),
  })
  .passthrough()

const gdtFrameSchema = z
  .object({
    origin: z.array(z.number()).min(2),
    derivation: z.string().optional(),
  })
  .passthrough()

/** The kernel verdict fields, verbatim from the gdt wire. */
const gdtVerdictSchema = z
  .object({
    conforms: z.enum(['in_spec', 'out_of_spec', 'not_evaluable']),
    tolerance_mm: z.number().optional(),
    tolerance_label: z.string().optional(),
    measured_mm: z.number().optional(),
    measured_label: z.string().optional(),
    fit_residual_mm: z.number().optional(),
    reason: z.string().optional(),
    datum_statuses: z.array(gdtDatumStatusSchema).optional(),
    frame: gdtFrameSchema.optional(),
  })
  .passthrough()

export const fcfCardSchema = z.object({
  /** Canonical characteristic id — the four certified ones, or any of the
   *  full notation set (straightness, cylindricity, total_runout, …). */
  characteristic: z.string(),
  tolerance: z.object({
    value_mm: z.number().optional(),
    /** Preformatted label (e.g. "0.10 mm") when value_mm alone is not it. */
    label: z.string().optional(),
    /** ⌀ — cylindrical zone. The one modifier the kernel's position
     *  evaluation already embodies. */
    diameter: z.boolean().optional(),
    /** S⌀ — spherical zone (composed notation, uncertified). */
    spherical_diameter: z.boolean().optional(),
    /** Material-condition / zone modifier id (mmc, lmc, projected, …).
     *  The kernel schema has NO such field — any value here makes the
     *  frame design intent, not a certificate. */
    modifier: z.string().optional(),
  }),
  /** Ordered datum references as authored (A, B, C). The kernel echo, when
   *  present, is `verdict.datum_statuses`. */
  datums: z.array(z.string()).optional(),
  /** Governing dialect, stated once per the policy doc. Decides how the
   *  Y14.5-2018 removals (concentricity, symmetry) are flagged. */
  standard: z.enum(['asme-y14.5-2018', 'iso-gps']).optional(),
  /** Kernel verdict, verbatim, when the frame was actually evaluated.
   *  Absent → the frame is authored intent awaiting (or outside) kernel
   *  evaluation. */
  verdict: gdtVerdictSchema.optional(),
  note: z.string().optional(),
})

export type FcfCard = z.infer<typeof fcfCardSchema>
export type FcfVerdict = z.infer<typeof gdtVerdictSchema>

// ── Refusal ───────────────────────────────────────────────────────────

/**
 * The producers a refusal is forwarded from name its verbatim sentence three
 * ways, all documented wire fields:
 *   - `reason`  — the MCP layer (`fail()`'s structuredContent, gate refusals,
 *                 kb_lookup, `successFalseRefusal`) and hand-authored cards;
 *   - `error`   — the backend error catalog body (`error_catalog.rs`:
 *                 `{ success: false, error_code, error, retryable, hint? }`);
 *   - `message` — the timeline routes' HTTP-200 refusal
 *                 (`handlers/timeline.rs`: `{ success: false, message }`).
 * The MCP timeline tools also wrap a non-catalog backend body as
 * `{ refused: <body> }`, so the same fields are read one level down.
 *
 * Precedence: `reason` > `error` > `message`, top level before `refused`,
 * and the typed catalog fields (`error_code`, `retryable`, `hint`) are lifted
 * from `refused` the same way. A top-level value always wins.
 *
 * The aliases apply ONLY to a payload that declares itself a failure —
 * `success === false`, `refused: true` or a `refused` body, or an
 * `error_code`. The app probes
 * tool results against this schema first (acp-blackboard.ts), and an
 * ordinary result that happens to carry a `message` string must never be
 * drawn as a refusal.
 */
function liftRefusalAliases(input: unknown): unknown {
  const top = asRecord(input)
  if (!top) return input
  // `refused: false` (verify_claim, claim.rs) is a SUCCESS marker — only
  // `refused: true` or a wrapped refusal body declares a failure.
  const declaresFailure =
    top.success === false ||
    top.refused === true ||
    asRecord(top.refused) !== null ||
    typeof top.error_code === 'string'
  if (!declaresFailure) return input
  const nested = asRecord(top.refused)
  const out: Record<string, unknown> = { ...top }
  const words = (r: Record<string, unknown> | null): string | undefined => {
    if (!r) return undefined
    for (const key of ['reason', 'error', 'message'] as const) {
      const v = r[key]
      if (typeof v === 'string' && v.length > 0) return v
    }
    return undefined
  }
  if (typeof out.reason !== 'string') {
    const reason = words(top) ?? words(nested)
    if (reason !== undefined) out.reason = reason
  }
  if (nested) {
    if (out.error_code === undefined && typeof nested.error_code === 'string') out.error_code = nested.error_code
    if (out.retryable === undefined && typeof nested.retryable === 'boolean') out.retryable = nested.retryable
    if (out.hint === undefined && typeof nested.hint === 'string') out.hint = nested.hint
  }
  return out
}

export const refusalCardSchema = z.preprocess(liftRefusalAliases, z.object({
  /** The backend's message VERBATIM — never paraphrased (the gdt.ts rule).
   *  Read from `error` / `message` / `refused.*` per `liftRefusalAliases`. */
  reason: z.string(),
  /** What was refused, named by role ("datum B on the upper bore", …). */
  subject: z.string().optional(),
  /** Where the refusal came from ("kernel", "api", a tool name). */
  source: z.string().optional(),
  /** Next actions — a refusal is a result with options, not a dead end. */
  options: z.array(z.string()).optional(),
  /** The error catalog's STABLE code (`error_catalog.rs` — its own doc says
   *  the prose `error` is free to evolve; the code is the thing to branch
   *  on). Optional: a hand-authored refusal has no code, and every card
   *  written before this field existed must keep validating. */
  error_code: z.string().optional(),
  /** Whether the SAME call can succeed on retry, verbatim from the catalog
   *  wire. Absent means the wire did not say — never guessed to false. */
  retryable: z.boolean().optional(),
  /** The one actionable next step — the backend's own `hint`, or the MCP
   *  layer's computed one (e.g. blend `r_max` arithmetic). Prose, but prose
   *  the producer authored for this specific code. */
  hint: z.string().optional(),
}))

export type RefusalCard = z.infer<typeof refusalCardSchema>

// ── Choices (authoring convention — see the top-of-file note) ─────────

const choiceOptionSchema = z.object({
  /** Sent verbatim as the next turn when this option is clicked. */
  value: z.string().min(1),
  /** Button text. */
  label: z.string().min(1),
  /** Secondary text beneath the label. */
  detail: z.string().optional(),
})

export const choicesCardSchema = z
  .object({
    question: z.string().min(1),
    options: z.array(choiceOptionSchema).min(1),
    /** UI-authored, never the agent: the value the user clicked. Absent
     *  means the question is still open. */
    selected: z.string().optional(),
  })
  // A `selected` that names no real option would be a fabricated answer —
  // refuse the render (falls back to raw text) rather than show it anyway.
  .refine((c) => c.selected === undefined || c.options.some((o) => o.value === c.selected), {
    message: 'selected does not match any option value',
    path: ['selected'],
  })

export type ChoicesCard = z.infer<typeof choicesCardSchema>
export type ChoiceOption = z.infer<typeof choiceOptionSchema>

// ── Detected (unfenced) choices ────────────────────────────────────────
//
// `.goosehints` is steering — an instruction the agent can ignore — so the
// board also enforces the outcome as a constraint: an agent line that asks a
// closed question as "Option A: … Option B: …" prose, without the
// `roshera:choices` fence, still gets clickable buttons. Deliberately
// narrow: this must never INVENT an option, only recognise one the agent
// itself explicitly labelled.

export interface DetectedChoiceOption {
  /** The label as written — "A", "B", "1" — display-only. */
  label: string
  /** Everything after "Option X:" on that line, the agent's own words,
   *  verbatim. This is what gets sent as the reply when clicked. */
  text: string
}

export interface DetectedChoiceSet {
  options: DetectedChoiceOption[]
}

/** "Option A:", "Option B:", "Option 1:" … at the start of a (trimmed)
 *  line. Deliberately just letters/digits — no bullets, no "Option A -",
 *  nothing inferred beyond what the agent explicitly labelled. */
const OPTION_LINE_RE = /^Option\s+([A-Za-z0-9]+):\s*(.+)$/

/**
 * Scan one agent-authored line's full text for its own "Option A: …" /
 * "Option B: …" enumeration. Requires at least two matching lines within
 * the same text to count as a genuine closed set — a single "Option A:" is
 * not a choice. If the text already contains a `roshera:choices` fence,
 * that path already renders buttons, so this defers unconditionally
 * (returns `null`) rather than double-rendering.
 *
 * Callers MUST gate this to `line.author === 'agent'` themselves — this
 * function has no notion of authorship, only text.
 */
export function detectEnumeratedChoices(text: string): DetectedChoiceSet | null {
  if (text.includes('```roshera:choices')) return null
  const options: DetectedChoiceOption[] = []
  for (const rawLine of text.split('\n')) {
    const match = OPTION_LINE_RE.exec(rawLine.trim())
    if (match) options.push({ label: match[1], text: match[2].trim() })
  }
  return options.length >= 2 ? { options } : null
}

// ── Merge result (api-server/src/branches.rs `MergeView`) ─────────────

const conflictWitnessSchema = z
  .object({
    id: z.string(),
    sequence_number: z.number().int().nonnegative(),
    timestamp: z.string(),
    operation_type: z.string(),
    author: z.string(),
    /** Full structured operation as tagged JSON — inspected, not rendered. */
    operation: z.unknown().optional(),
  })
  .passthrough()

const conflictViewSchema = z
  .object({
    subject: z.string(),
    /** Taxonomy verdict: concurrent_modification | delete_modify |
     *  operation_conflict | dependency_conflict | topological_conflict. */
    conflict_type: z.string(),
    source_event: conflictWitnessSchema.nullish(),
    target_event: conflictWitnessSchema.nullish(),
    /** Derived from the typed fields, never the other way around. */
    summary: z.string(),
  })
  .passthrough()

export const mergeCardSchema = z.object({
  success: z.boolean(),
  merged_into: z.string(),
  strategy: z.string().optional(),
  events_merged: z.number().int().nonnegative().optional(),
  conflicts: z.array(conflictViewSchema).default([]),
  statistics: z
    .object({
      events_merged: z.number().int().nonnegative(),
      conflicts_count: z.number().int().nonnegative(),
      auto_resolved: z.number().int().nonnegative(),
      entities_affected: z.number().int().nonnegative(),
      duration_ms: z.number().nonnegative(),
    })
    .passthrough()
    .optional(),
  /** Authoring annotation: the source branch's display name. */
  source: z.string().optional(),
})

export type MergeCard = z.infer<typeof mergeCardSchema>
export type MergeConflict = z.infer<typeof conflictViewSchema>
export type MergeConflictWitness = z.infer<typeof conflictWitnessSchema>

// ── Soundness certificate (roshera-mcp/src/core.ts projection) ────────

/** true / false / null — null means NOT RUN, and not-run ≠ passed. */
const triState = z.boolean().nullish()

/** The consistency conjuncts (`ConstructionConsistency`, `LabelsConsistency`,
 *  `EyesConsistency` in provenance.rs) arrive as their `label()` words.
 *  Only `inconsistent` is unsound; `not_applicable` means there was nothing
 *  to check. Booleans are still accepted for older transcripts. */
const consistency = z
  .union([z.enum(['consistent', 'inconsistent', 'not_applicable']), z.boolean()])
  .nullish()

/** The topology certificate's tri-state (`TopologyConsistency::label()` in
 *  provenance.rs): `not_run` is its own word there, and reads as not run. */
const topologyConsistency = z
  .union([z.enum(['consistent', 'inconsistent', 'not_run']), z.boolean()])
  .nullish()

/** Betti numbers: lumps, tunnels, voids. */
const bettiSchema = z.object({ b0: z.number(), b1: z.number(), b2: z.number() })

export type BettiNumbers = z.infer<typeof bettiSchema>

export type InvariantValue =
  | boolean
  | 'consistent'
  | 'inconsistent'
  | 'not_applicable'
  | 'not_run'
  | null
  | undefined
export type InvariantState = 'pass' | 'fail' | 'na' | 'not_run'

/** How one invariant reads: proven, failed, not applicable, or not run. */
export function invariantState(v: InvariantValue): InvariantState {
  if (v === true || v === 'consistent') return 'pass'
  if (v === false || v === 'inconsistent') return 'fail'
  if (v === 'not_applicable') return 'na'
  return 'not_run'
}

const asRecord = (v: unknown): Record<string, unknown> | null =>
  v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null

/** verify_part names watertightness `brep_watertight` and nests the full
 *  certificate under `cert`. Fill the card's fields from those when the
 *  top-level ones are absent; a top-level value always wins. */
function liftSoundnessAliases(input: unknown): unknown {
  const top = asRecord(input)
  if (!top) return input
  const cert = asRecord(top.cert)
  const out: Record<string, unknown> = { ...top }
  const fill = (key: string, value: unknown) => {
    if (out[key] == null && value != null) out[key] = value
  }
  fill('watertight', top.brep_watertight)
  if (cert) {
    fill('watertight', cert.watertight)
    fill('euler_characteristic', cert.euler_characteristic)
    fill('open_edges', cert.boundary_edges)
    fill('nonmanifold_edges', cert.nonmanifold_edges)
    fill('errors', cert.errors)
    fill('topology_consistent', cert.topology_consistent)
    fill('topology', cert.topology)
    fill('certificate_id', cert.certificate_id)
  }
  return out
}

export const soundnessCardSchema = z.preprocess(
  liftSoundnessAliases,
  z.object({
    /** Authoring annotation: the part's display name. */
    part: z.string().optional(),
    part_id: z.number().nullish(),
    sound: triState,
    brep_valid: triState,
    watertight: triState,
    manifold: triState,
    /** Every shell faces out of the material (bodies enclose positive volume, voids negative). */
    shells_outward: triState,
    self_intersection_free: triState,
    construction_consistent: consistency,
    labels_consistent: consistency,
    tessellation_clean: triState,
    mesh_quality_clean: triState,
    eyes_consistent: consistency,
    /** B-Rep and mesh Betti numbers agree (absent on older payloads: not run). */
    topology_consistent: topologyConsistency,
    /** The two Betti counts behind `topology_consistent`; either may be null. */
    topology: z
      .object({
        brep: bettiSchema.nullish(),
        mesh: bettiSchema.nullish(),
        notes: z.array(z.string()).nullish(),
      })
      .nullish(),
    euler_characteristic: z.number().nullish(),
    open_edges: z.number().nullish(),
    nonmanifold_edges: z.number().nullish(),
    face_count: z.number().nullish(),
    volume: z.number().nullish(),
    errors: z.array(z.string()).nullish(),
    /** The kernel's one-line verdict, verbatim. */
    verdict: z.string().nullish(),
    /** The certificate's id: SHA-256 of its content (api-server `certificate_json`). */
    certificate_id: z.string().nullish(),
  }),
)

export type SoundnessCard = z.infer<typeof soundnessCardSchema>

const bettiLabel = (b: BettiNumbers) => `${b.b0} · ${b.b1} · ${b.b2}`

/** The Betti numbers (lumps · tunnels · voids) beside the topology line:
 *  `1 · 4 · 0` when the B-Rep and mesh counts agree or only one was taken,
 *  `1 · 4 · 0 ≠ 1 · 3 · 0` (B-Rep first) when they differ, nothing when
 *  neither was. */
export function topologyLabel(card: SoundnessCard): string | undefined {
  const brep = card.topology?.brep
  const mesh = card.topology?.mesh
  if (brep && mesh) {
    const same = brep.b0 === mesh.b0 && brep.b1 === mesh.b1 && brep.b2 === mesh.b2
    return same ? bettiLabel(brep) : `${bettiLabel(brep)} ≠ ${bettiLabel(mesh)}`
  }
  if (brep) return bettiLabel(brep)
  if (mesh) return bettiLabel(mesh)
  return undefined
}

// ── Part summary (mass properties + placement + verdict) ──────────────
//
// The answer to "what did you build": one part, its size, its mass, and
// whether the kernel certified it. Field names are the wire's own —
// `MassPropertiesReport` (geometry-engine readable/part.rs: `volume` mm³,
// `surface_area` mm², `mass` kg, `material { name, density }`,
// `center_of_mass` mm, `provenance` per quantity), get_part's
// `location.dimensions_world` (world bounding extents, mm), and
// verify_part's `sound` — so the agent copies numbers, never retypes them.

/** `Exactness` (primitives/solid.rs, `#[serde(tag = "exactness")]`). */
const exactnessSchema = z.discriminatedUnion('exactness', [
  z.object({ exactness: z.literal('exact') }).passthrough(),
  z
    .object({
      exactness: z.literal('approximate'),
      method: z.string(),
      rel_error_bound: z.number().nonnegative(),
    })
    .passthrough(),
  z.object({ exactness: z.literal('unavailable') }).passthrough(),
])

export const partCardSchema = z
  .object({
    /** The part's name, by its role ("Hub flange"). */
    part: z.string().min(1).optional(),
    part_id: z.number().int().nullish(),
    /** World bounding extents X × Y × Z, mm (`location.dimensions_world`). */
    dimensions_world: z.tuple([z.number(), z.number(), z.number()]).optional(),
    volume: z.number().nonnegative().optional(),
    surface_area: z.number().nonnegative().optional(),
    mass: z.number().nonnegative().optional(),
    /** `{ name, density }`; a material given by its name alone ("steel", as
     *  an agent may write it) is that name. */
    material: z.preprocess(
      (v) => (typeof v === 'string' ? { name: v } : v),
      z.object({ name: z.string(), density: z.number().optional() }).passthrough().optional(),
    ),
    center_of_mass: z.tuple([z.number(), z.number(), z.number()]).optional(),
    /** Per-quantity exactness, verbatim — an approximate volume says so. A
     *  provenance in words says nothing per quantity: it reads as unstated,
     *  never guessed (a card with one failed whole -- seen rehearsing the
     *  product video, 2026-12-16). */
    provenance: z.preprocess((v) => (typeof v === 'string' ? undefined : v), z
      .object({
        volume: exactnessSchema.optional(),
        center_of_mass: exactnessSchema.optional(),
        inertia: exactnessSchema.optional(),
      })
      .passthrough()
      .optional()),
    /** verify_part's `sound`, verbatim. null / absent = not certified. */
    sound: triState,
    /** Authoring annotation: one short line (math allowed). */
    note: z.string().optional(),
  })
  .refine((c) => c.part !== undefined || c.part_id != null, {
    message: 'name the part (part or part_id)',
    path: ['part'],
  })
  .refine((c) => c.dimensions_world !== undefined || c.volume !== undefined || c.mass !== undefined, {
    message: 'a part summary carries at least one measured quantity (dimensions_world, volume or mass)',
    path: ['volume'],
  })

export type PartCard = z.infer<typeof partCardSchema>
export type Exactness = z.infer<typeof exactnessSchema>

// ── Drawing sheet summary ─────────────────────────────────────────────
//
// The answer to "is the sheet ready": paper, scale, views, how many
// dimensions it carries, and the sheet certificate's two separate claims —
// `sound` (what the sheet shows is true of the model) and `complete` (it
// shows everything; drawing_dimensions). Field names follow the MCP drawing
// tools (make_drawing: `drawing_id`, `quality { passed, issues }`;
// drawing_read_semantics: `name`, `views`, `projection`;
// drawing_dimensions: `sound`, `complete`, `omission_summary`). `sheet` and
// `scale` are the title-block facts as printed.

export const sheetCardSchema = z
  .object({
    name: z.string().min(1).optional(),
    drawing_id: z.string().min(1).optional(),
    /** ISO paper size as printed ("A3"). */
    sheet: z.string().min(1).optional(),
    /** Sheet scale as printed ("1:2"). */
    scale: z.string().min(1).optional(),
    projection: z.enum(['first', 'third']).optional(),
    views: z.array(z.string()).optional(),
    dimensions_placed: z.number().int().nonnegative().optional(),
    /** Model dimensions on no view (drawing_dimensions omissions). */
    dimensions_omitted: z.number().int().nonnegative().optional(),
    sound: triState,
    complete: triState,
    /** make_drawing's layout-quality report; `passed: false` is a failure. */
    quality: z
      .object({ passed: z.boolean(), issues: z.array(z.unknown()).optional() })
      .passthrough()
      .optional(),
    /** Verbatim omission lines from the certificate. */
    omission_summary: z.array(z.string()).optional(),
    /**
     * The certificate's station graph, verbatim (drawing_dimensions
     * `stations`): one line per axis -- "Y · 2 of 3 located ✗ · y = 10
     * (face 7) located by nothing" -- then the faces no axis can check.
     */
    stations: z.array(z.string()).optional(),
    note: z.string().optional(),
  })
  .refine((c) => c.name !== undefined || c.drawing_id !== undefined, {
    message: 'name the sheet (name or drawing_id)',
    path: ['name'],
  })

export type SheetCard = z.infer<typeof sheetCardSchema>

/**
 * A station-graph line's own verdict, as the kernel wrote it: a tick when
 * every station on the axis is located, a cross when one is not, undecided
 * for a line that says neither (the faces no axis can check).
 */
export function stationLineStatus(line: string): boolean | null {
  if (line.includes('✗')) return false
  if (line.includes('✓')) return true
  return null
}

// ── Measured-values table ─────────────────────────────────────────────
//
// Several numbers at once — a bore and its fit band, a wall against its
// limit, a stress against its allowable. `pass` is per row and tri-state:
// true / false is a decided check, null is a check that could not be
// decided, and an absent `pass` is a reported value, not a check.

const measureRowSchema = z.object({
  /** What was measured, by role (math allowed: "$K_t$ at the fillet"). */
  quantity: z.string().min(1),
  /** The number, or exact text where a number is not the answer ("H7/g6"). */
  value: z.union([z.number(), z.string().min(1)]),
  unit: z.string().optional(),
  /** The limit or band it is judged against, as written. */
  limit: z.union([z.number(), z.string()]).optional(),
  /** Where the value or limit comes from (a standard, the kernel, a chart). */
  source: z.string().optional(),
  pass: z.boolean().nullable().optional(),
})

export const measuresCardSchema = z.object({
  title: z.string().optional(),
  part: z.string().optional(),
  rows: z.array(measureRowSchema).min(1),
  note: z.string().optional(),
})

export type MeasuresCard = z.infer<typeof measuresCardSchema>
export type MeasureRow = z.infer<typeof measureRowSchema>

// ── Concept set (authoring convention — concept-recipe.ts) ────────────

export type ConceptCard = ConceptSet

// ── Step row (Blackboard round B1, 2026-12-21) ────────────────────────
//
// One line of work: the operation's icon, a few words, ONE number and a
// status, like a line of a work log (Varun 12-21: "each line of work that is
// executed ... with limited text"). Written by `blackboard_add_entry`'s
// `step` argument (roshera-mcp tools/blackboard.ts), which builds the JSON by
// construction and refuses an over-long row before it is written; the same
// limit is enforced here, so a hand-written fence over it shows its error and
// is never shown cut short. Not a certificate: a step colours no marker and
// makes no evidence mark -- the soundness card is still the proof.

/** Every operation a step row can name; each has one icon (the ribbon's). */
export const STEP_OPS = [
  'box',
  'cylinder',
  'sphere',
  'cone',
  'torus',
  'sketch',
  'extrude',
  'revolve',
  'hole',
  'fillet',
  'chamfer',
  'shell',
  'union',
  'subtract',
  'intersect',
  'pattern-circular',
  'pattern-linear',
  'mirror',
  'move',
  'check',
  'measure',
  'section',
  'datum',
  'drawing',
  'import',
  'export',
  'dfm',
  'other',
] as const

/** done, refused (the kernel said no, with a reason), failed (an error),
 *  running, unsure (ran but could not be decided), unchecked (not verified). */
export const STEP_STATUSES = ['done', 'refused', 'failed', 'running', 'unsure', 'unchecked'] as const

/** Title and value together, in characters as read (Ø and × count one). */
export const STEP_TITLE_MAX = 48
/** The one-line reason a refused or failed row shows under itself. */
export const STEP_REASON_MAX = 160

export type StepOp = (typeof STEP_OPS)[number]
export type StepStatus = (typeof STEP_STATUSES)[number]

const chars = (s: string) => [...s].length

/** How long a row reads: the title, a space, and the value. */
export function stepTitleLength(title: string, value?: string): number {
  return chars(title) + (value ? 1 + chars(value) : 0)
}

/** The row's bold verb ("Hole ×4") and quiet object ("counterbored M8"). */
export function stepTitleParts(title: string): { verb: string; object: string } {
  const m = /^(\S+(?:\s+×\s?\d+)?)\s*(.*)$/.exec(title.trim())
  return m ? { verb: m[1], object: m[2] } : { verb: title.trim(), object: '' }
}

export const stepCardSchema = z
  .object({
    op: z.enum(STEP_OPS),
    /** Verb and object: "Hole ×4 counterbored M8". */
    title: z.string().min(1),
    /** ONE number, as the engineer reads it: "Ø15 × 8.6", "R4", "144 853 mm³". */
    value: z.string().min(1).optional(),
    status: z.enum(STEP_STATUSES),
    /** One line: why it was refused, failed or could not be decided. */
    reason: z
      .string()
      .min(1)
      .max(STEP_REASON_MAX)
      .refine((r) => !r.includes('\n'), { message: 'a reason is one line' })
      .optional(),
    /** The rest -- the full message, the numbers behind it -- behind the row's arrow. */
    detail: z.string().optional(),
    /** The timeline step this operation made, when the tool returned it. */
    sequence: z.number().int().nonnegative().optional(),
    part_id: z.number().int().optional(),
  })
  .superRefine((c, ctx) => {
    const n = stepTitleLength(c.title, c.value)
    if (n > STEP_TITLE_MAX) {
      ctx.addIssue({
        code: z.ZodIssueCode.custom,
        path: ['title'],
        message: `title and value are ${n} characters; a step row holds at most ${STEP_TITLE_MAX}`,
      })
    }
  })

export type StepCard = z.infer<typeof stepCardSchema>

// ── Plan (Blackboard round B3, 2026-12-21) ────────────────────────────
//
// The agent states its plan as ONE line: the steps it will take, each a step
// row's op, title and value (Varun 12-21, decision 5). The board draws the
// steps dashed and fills each as the server's step rows arrive
// (`lib/blackboard-plan.ts`); the engineer can reorder, skip or remove a step
// by right-clicking it, which rewrites this fence and tells the agent. A
// plan step is held to the step row's 48 characters, so a filled step and a
// planned one read alike. `ask` is a question to the engineer (filled by a
// choices card) and `check` the certificate (filled by a soundness card).
// The agent writes the fence in a line's text; `blackboard_add_entry` and
// `blackboard_edit_entry` refuse a malformed one (roshera-mcp tools/blackboard.ts).

export const PLAN_OPS = [...STEP_OPS, 'ask'] as const
export type PlanOp = (typeof PLAN_OPS)[number]
/** A plan longer than this is a programme, not a turn's plan. */
export const PLAN_MAX_STEPS = 12

const planStepSchema = z
  .object({
    op: z.enum(PLAN_OPS),
    title: z.string().min(1),
    value: z.string().min(1).optional(),
    /** Written by the UI when the engineer skips the step; never by the agent. */
    skip: z.literal(true).optional(),
  })
  .superRefine((c, ctx) => {
    const n = stepTitleLength(c.title, c.value)
    if (n > STEP_TITLE_MAX) {
      ctx.addIssue({
        code: z.ZodIssueCode.custom,
        path: ['title'],
        message: `title and value are ${n} characters; a plan step holds at most ${STEP_TITLE_MAX}`,
      })
    }
  })

export const planCardSchema = z.object({
  steps: z.array(planStepSchema).min(1).max(PLAN_MAX_STEPS),
})

export type PlanCard = z.infer<typeof planCardSchema>
export type PlanStep = z.infer<typeof planStepSchema>

// ── Fence parsing ─────────────────────────────────────────────────────

export const CARD_FENCE_PREFIX = 'roshera:'

export type BlackboardCard =
  | { kind: 'dfm'; card: DfmCard }
  | { kind: 'fcf'; card: FcfCard }
  | { kind: 'refusal'; card: RefusalCard }
  | { kind: 'merge'; card: MergeCard }
  | { kind: 'soundness'; card: SoundnessCard }
  | { kind: 'choices'; card: ChoicesCard }
  | { kind: 'part'; card: PartCard }
  | { kind: 'sheet'; card: SheetCard }
  | { kind: 'measures'; card: MeasuresCard }
  | { kind: 'concept'; card: ConceptCard }
  | { kind: 'step'; card: StepCard }
  | { kind: 'plan'; card: PlanCard }

export type CardKind = BlackboardCard['kind']

/** Every fence kind the board renders as a card. The agent policy
 *  (roshera-agent-policy.md) must teach each one — a card kind the agent is
 *  never told about is a renderer wired to nothing (test/agent-policy-cards). */
export const CARD_KINDS: readonly CardKind[] = [
  'dfm',
  'fcf',
  'refusal',
  'merge',
  'soundness',
  'choices',
  'part',
  'sheet',
  'measures',
  'concept',
  'step',
  'plan',
]

/** `choices` is hand-authored YAML per `.goosehints`; every other card is a
 *  JSON echo of a wire type. Malformed input in either format yields `null`
 *  here — the caller reports it as a parse error, never a half-card. */
function parseCardSource(kind: CardKind, source: string): { ok: true; json: unknown } | { ok: false; error: string } {
  try {
    return { ok: true, json: kind === 'choices' ? parseYaml(source) : JSON.parse(source) }
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : `invalid ${kind === 'choices' ? 'YAML' : 'JSON'}` }
  }
}

/** Extract a card kind from a fence language / markdown code className
 *  (`language-roshera:dfm` or bare `roshera:dfm`). */
export function cardKindFromLanguage(language: string | undefined): CardKind | null {
  if (!language) return null
  const lang = language.replace(/^language-/, '').trim().toLowerCase()
  if (!lang.startsWith(CARD_FENCE_PREFIX)) return null
  const kind = lang.slice(CARD_FENCE_PREFIX.length)
  return (CARD_KINDS as readonly string[]).includes(kind) ? (kind as CardKind) : null
}

export type CardParseResult =
  | { ok: true; card: BlackboardCard }
  | { ok: false; error: string }

/** Parse + validate a fenced card payload. Invalid JSON or a shape the
 *  schema rejects yields a typed error — the caller falls back to rendering
 *  the raw fence (honest, never a half-card). */
export function parseCard(kind: CardKind, source: string): CardParseResult {
  const parsed = parseCardSource(kind, source)
  if (!parsed.ok) return { ok: false, error: parsed.error }
  const json = parsed.json
  const fail = (r: z.SafeParseReturnType<unknown, unknown>): CardParseResult => ({
    ok: false,
    error:
      r.success || r.error.issues.length === 0
        ? 'schema mismatch'
        : r.error.issues
            .slice(0, 3)
            .map((i) => `${i.path.join('.') || '(root)'}: ${i.message}`)
            .join('; '),
  })
  switch (kind) {
    case 'dfm': {
      // Pick the shape first so a broken payload reports its own fields,
      // not a bare "Invalid input" from the union.
      const isReport = asRecord(json) !== null && 'verdicts' in (json as Record<string, unknown>)
      const r = (isReport ? dfmReportCardSchema : dfmRuleCardSchema).safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'fcf': {
      const r = fcfCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'refusal': {
      const r = refusalCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'merge': {
      const r = mergeCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'soundness': {
      const r = soundnessCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'choices': {
      const r = choicesCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'part': {
      const r = partCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'sheet': {
      const r = sheetCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'measures': {
      const r = measuresCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'concept': {
      const r = conceptSetSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'step': {
      const r = stepCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
    case 'plan': {
      const r = planCardSchema.safeParse(json)
      return r.success ? { ok: true, card: { kind, card: r.data } } : fail(r)
    }
  }
}

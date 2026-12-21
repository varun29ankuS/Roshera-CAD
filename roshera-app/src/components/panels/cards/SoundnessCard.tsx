import { useContext, useState, type ComponentType } from 'react'
import { ChevronDown, ChevronRight, ShieldCheck } from '@/components/ui/icons'
import { rowMenu, type MenuAction } from '@/lib/row-menu'
import { OpIcon } from './StateMark'
import { RowMenu, menuAt, type RowMenuState } from './RowMenu'
import { useRowState } from './row-state-context'
import { CardActionsContext } from './card-actions-context'
import { needs } from './StepCard'
import { rowKey } from '@/lib/blackboard-plan'
import {
  BrepIcon,
  ConstructionIcon,
  DualViewIcon,
  LabelsIcon,
  ManifoldIcon,
  MeshQualityIcon,
  NoIntersectionIcon,
  OutwardIcon,
  TessellationIcon,
  TopologyIcon,
  WatertightIcon,
} from './cert-icons'
import {
  invariantState,
  topologyLabel,
  type InvariantValue,
  type SoundnessCard as SoundnessCardData,
} from '@/lib/blackboard-cards'
import { CardShell, CertRow, CertRows, Chip, Claim, KV, type CardAccent } from './card-chrome'
import { eulerGenus, fmtNum } from './format'

/**
 * SOUNDNESS CERTIFICATE CARD
 * ==========================
 * The kernel's per-part certificate, in the projection the MCP layer already
 * builds (roshera-mcp/src/core.ts): each invariant is TRI-STATE — proven,
 * failed, or NOT RUN — and the three are rendered distinctly because a check
 * that did not run is not a check that passed. `sound` is the authoritative
 * conjunction only when the full certificate ran; a partial certificate is
 * shown as partial, never rounded up. The consistency conjuncts have a
 * fourth state, not_applicable (nothing to check on this part): a grey "n/a",
 * neither a tick nor a cross, and not counted as not-run.
 *
 * The invariants render ONE PER LINE (Varun, 2026-11-26, superseding the
 * 2026-08-01 wrapped badge row: "line by line with a right tick at the end
 * with icons ... so that the whole thing looks very professional"): an icon,
 * the full claim name, the measured evidence where the certificate carries
 * it, and the verdict aligned at the right edge. The icon only marks the
 * row; the full name beside it carries the meaning, so no icon has to be
 * learned. A failed line is set heavier, so the one that does not hold still
 * stands out in a column of ticks.
 */
type InvariantKey =
  | 'brep_valid'
  | 'watertight'
  | 'manifold'
  | 'shells_outward'
  | 'self_intersection_free'
  | 'construction_consistent'
  | 'labels_consistent'
  | 'tessellation_clean'
  | 'mesh_quality_clean'
  | 'eyes_consistent'
  | 'topology_consistent'

/** Badge status and hover word per state. `na` is its own state: the check
 *  had nothing to judge on this part, which is neither a pass nor a fail. */
const BADGE: Record<ReturnType<typeof invariantState>, { status: boolean | null | 'na'; word: string }> = {
  pass: { status: true, word: 'proven' },
  fail: { status: false, word: 'FAILED' },
  na: { status: 'na', word: 'not applicable to this part' },
  not_run: { status: null, word: 'not run — not-run is not a pass' },
}

const INVARIANTS: ReadonlyArray<{
  key: InvariantKey
  /** The full claim, shown on its line, never abbreviated. */
  name: string
  /** Hover text: what the claim asserts. */
  long: string
  icon: ComponentType<{ size?: number | string; className?: string }>
  /** The measured evidence for this line, when the card carries it. */
  value?: (card: SoundnessCardData) => string | undefined
}> = [
  {
    key: 'brep_valid',
    name: 'B-Rep valid',
    long: 'B-Rep valid',
    icon: BrepIcon,
    value: (c) => (c.face_count != null ? `${fmtNum(c.face_count)} faces` : undefined),
  },
  {
    key: 'watertight',
    name: 'Watertight',
    long: 'watertight: every edge shared by exactly two faces',
    icon: WatertightIcon,
    value: (c) => (c.open_edges != null ? `${fmtNum(c.open_edges)} open edges` : undefined),
  },
  {
    key: 'manifold',
    name: 'Manifold',
    long: 'manifold',
    icon: ManifoldIcon,
    value: (c) =>
      c.nonmanifold_edges != null ? `${fmtNum(c.nonmanifold_edges)} non-manifold` : undefined,
  },
  { key: 'shells_outward', name: 'Shells face outward', long: 'every shell faces out of the material', icon: OutwardIcon },
  { key: 'self_intersection_free', name: 'No self-intersection', long: 'self-intersection-free', icon: NoIntersectionIcon },
  { key: 'construction_consistent', name: 'Construction consistent', long: 'construction consistent', icon: ConstructionIcon },
  { key: 'labels_consistent', name: 'Labels consistent', long: 'labels consistent', icon: LabelsIcon },
  { key: 'tessellation_clean', name: 'Tessellation clean', long: 'tessellation clean', icon: TessellationIcon },
  { key: 'mesh_quality_clean', name: 'Mesh quality', long: 'mesh quality clean', icon: MeshQualityIcon },
  {
    key: 'eyes_consistent',
    name: 'Dual-view consistent',
    long: 'every recognised feature references a live face of the part',
    icon: DualViewIcon,
  },
  {
    key: 'topology_consistent',
    name: 'Topology consistent',
    long: 'lumps · tunnels · voids (Betti numbers) agree between the exact B-Rep and the mesh',
    icon: TopologyIcon,
    value: topologyLabel,
  },
]

/**
 * A sound certificate reads as one quiet line -- the check, the part, its
 * volume -- with the green inspection stamp on its icon (round B3: the ONLY
 * green on the board) and the full table one click away (round B1,
 * 2026-12-21: "tick or cross, not prose"). An unsound or partial one stays
 * open: those are the ones the engineer must read.
 */
export function SoundnessCard({ card, source = '' }: { card: SoundnessCardData; source?: string }) {
  const [open, setOpen] = useState(false)
  const [menu, setMenu] = useState<RowMenuState | null>(null)
  const { scope } = useRowState(source)
  const actions = useContext(CardActionsContext)
  if (card.sound !== true) return <SoundnessTable card={card} />
  const who = card.part ?? (card.part_id != null ? `part ${card.part_id}` : 'the part')
  const volume = card.volume != null ? `${fmtNum(card.volume)} mm³` : undefined
  const certificateId = card.certificate_id ?? undefined
  const model = rowMenu({ kind: 'cert', title: `Check ${who} · sound`, value: volume, hasDetail: true, certificateId })
  // Copying needs the board's clipboard action; opening the table never does.
  const items = model.items.map((it) => (it.id === 'copy-cert' && it.enabled && !needs(it.id, actions) ? { ...it, enabled: false, why: 'Not available on this board.', shortcut: undefined } : it))
  const run = (id: MenuAction) => {
    if (id === 'open-check') setOpen(true)
    // The id is SHA-256 of the certificate's content (api-server
    // `certificate_json`): pasted anywhere, it names exactly this check.
    if (id === 'copy-cert' && certificateId) actions?.copyText?.(certificateId)
  }
  return (
    <div
      className="my-px"
      data-mark="cert"
      data-row-key={scope ? rowKey(scope.lineId, source) : undefined}
      onContextMenu={(e) => setMenu(menuAt(e))}
    >
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-label={`Check ${who}: sound, checked and proven. ${open ? 'Hide' : 'Show'} the certificate`}
        className="cad-focus grid w-full grid-cols-[18px_auto_minmax(0,1fr)_auto_12px] items-center gap-x-1.5 rounded-sm px-1 py-[3px] text-left text-[13px] leading-snug hover:bg-accent/40"
      >
        <OpIcon op="check" mark="cert" />
        <span className="whitespace-nowrap font-semibold text-foreground">Check</span>
        <span className="min-w-0 truncate text-muted-foreground" title={`${who}: a closed, sound solid`}>{who} · sound</span>
        <span className="whitespace-nowrap font-mono text-[12px] tabular-nums text-foreground/90">{volume ?? ''}</span>
        <span className="flex w-3 justify-center text-muted-foreground/70">
          {open ? <ChevronDown size={11} aria-hidden /> : <ChevronRight size={11} aria-hidden />}
        </span>
      </button>
      {open && <SoundnessTable card={card} />}
      {menu && <RowMenu at={menu} header={model.header} items={items} onClose={() => setMenu(null)} run={run} />}
    </div>
  )
}

function SoundnessTable({ card }: { card: SoundnessCardData }) {
  const sound = card.sound ?? null
  const accent: CardAccent = sound === true ? 'pass' : sound === false ? 'fail' : 'neutral'
  const stateOf = (key: InvariantKey) => invariantState(card[key] as InvariantValue)
  const notRun = INVARIANTS.filter((inv) => stateOf(inv.key) === 'not_run').length
  const genus = card.euler_characteristic != null ? eulerGenus(card.euler_characteristic) : null

  const titleText = card.part
    ? `Soundness — ${card.part}`
    : card.part_id != null
      ? `Soundness — part ${card.part_id}`
      : 'Soundness certificate'

  return (
    <CardShell
      accent={accent}
      icon={ShieldCheck}
      titleText={titleText}
      title={
        card.part ? (
          <>Soundness — {card.part}</>
        ) : card.part_id != null ? (
          <>Soundness — part {card.part_id}</>
        ) : (
          'Soundness certificate'
        )
      }
      chip={
        sound === true ? (
          <Chip accent="pass" title="Every certified invariant holds — the kernel asserts a closed, sound solid">
            sound
          </Chip>
        ) : sound === false ? (
          <Chip accent="fail">unsound</Chip>
        ) : (
          <Chip accent="neutral" dashed title="The full certificate has not run — not-run is not a pass">
            partial · {notRun} not run
          </Chip>
        )
      }
    >
      <CertRows>
        {INVARIANTS.map(({ key, name, long, icon, value }) => {
          const badge = BADGE[stateOf(key)]
          return (
            <CertRow
              key={key}
              status={badge.status}
              name={name}
              icon={icon}
              value={value?.(card)}
              title={`${long}: ${badge.word}`}
            />
          )
        })}
      </CertRows>

      {card.verdict && <div className="mt-1.5 text-[11px] text-foreground/80">{card.verdict}</div>}

      <div className="mt-1.5 grid grid-cols-1 gap-x-4 gap-y-0.5 @xs:grid-cols-2">
        {card.euler_characteristic != null && (
          <KV label="Euler characteristic χ">{fmtNum(card.euler_characteristic)}</KV>
        )}
        {card.volume != null && <KV label="volume">{fmtNum(card.volume)} mm³</KV>}
      </div>
      {card.euler_characteristic != null &&
        card.watertight === true &&
        card.manifold === true &&
        genus !== null && (
          <div className="mt-0.5 text-[11px] text-muted-foreground/80">
            genus {genus} — closed orientable surface, g = (2 − χ) / 2
          </div>
        )}

      {card.errors != null && card.errors.length > 0 && (
        <div className="mt-1.5 flex flex-col gap-0.5">
          {card.errors.map((e, i) => (
            <Claim key={i} status={false}>
              {e}
            </Claim>
          ))}
        </div>
      )}
    </CardShell>
  )
}

import { useContext, useState, type ReactNode } from 'react'
import { Box, ChevronDown, ChevronRight } from '@/components/ui/icons'
import type { Exactness, PartCard as PartCardData } from '@/lib/blackboard-cards'
import { CardShell, Chip, type CardAccent } from './card-chrome'
import { CardText } from './CardText'
import { fmtNum } from './format'
import { PartSketch } from './PartSketch'
import { LivePartContext } from './part-mesh-context'

/**
 * PART SUMMARY CARD
 * =================
 * "What did you build", answered in one glance: the part's size, volume,
 * mass and material, and the certificate's verdict in the corner. Numbers
 * are the wire's own (mass properties, placement, verify_part); a quantity
 * the kernel computed approximately says so beside the value, and one it
 * could not compute says "unavailable" — never a bare number presented as
 * exact. `sound` absent or null is "not certified": a dashed chip, never a
 * tick.
 *
 * Round B1 (2026-12-21): the part itself is drawn beside its numbers, in the
 * pencil look, from the mesh the viewport holds for it (`PartSketch`) -- only
 * on the newest turn's card, since that mesh is the part as it is now; size,
 * mass, material and volume show, and the rest opens under "details".
 */

/** The exactness word shown beside a value, or nothing when exact/absent. */
function exactnessDetail(e: Exactness | undefined): string | null {
  if (e === undefined || e.exactness === 'exact') return null
  if (e.exactness === 'unavailable') return 'unavailable'
  return `±${fmtNum(e.rel_error_bound * 100)}% (${e.method.replace(/_/g, ' ')})`
}

export function PartCard({ card }: { card: PartCardData }) {
  // Drawn only in the newest turn that names a part (see LivePartContext).
  const live = useContext(LivePartContext)
  const sound = card.sound ?? null
  const accent: CardAccent = sound === true ? 'pass' : sound === false ? 'fail' : 'neutral'
  const name = card.part ?? `part ${card.part_id}`
  const volumeDetail = exactnessDetail(card.provenance?.volume)
  const comDetail = exactnessDetail(card.provenance?.center_of_mass)

  return (
    <CardShell
      accent={accent}
      icon={Box}
      title={name}
      chip={
        sound === true ? (
          <Chip accent="pass" title="The kernel certified this part sound — a closed, manifold solid">
            sound
          </Chip>
        ) : sound === false ? (
          <Chip accent="fail">unsound</Chip>
        ) : (
          <Chip accent="neutral" dashed title="No certificate on this summary — not certified is not sound">
            not certified
          </Chip>
        )
      }
    >
      <div className="mt-1.5 flex items-start gap-2.5">
        {live && card.part_id != null && <PartSketch partId={card.part_id} size={104} label={`${name}`} />}
        <div className="min-w-0 flex-1">
          {card.dimensions_world && (
            <div className="font-mono text-[13px] tabular-nums text-foreground/90">
              {card.dimensions_world.map(fmtNum).join(' × ')}
              <span className="ml-1 text-[11px] text-muted-foreground">mm</span>
            </div>
          )}
          <div className="mt-1 flex flex-col gap-y-0.5">
            {card.mass !== undefined && (
              <KV label="mass">
                {fmtNum(card.mass)} kg
                {volumeDetail && <span className="ml-1 text-muted-foreground/80">{volumeDetail}</span>}
              </KV>
            )}
            {card.material && (
              <KV label="material">
                {card.material.name}
                {card.material.density !== undefined && (
                  <span className="ml-1 text-muted-foreground/80">{fmtNum(card.material.density)} kg/m³</span>
                )}
              </KV>
            )}
            {card.volume !== undefined && (
              <KV label="volume">
                {fmtNum(card.volume)} mm³
                {volumeDetail && <span className="ml-1 text-muted-foreground/80">{volumeDetail}</span>}
              </KV>
            )}
          </div>
          <PartDetails card={card} comDetail={comDetail} />
        </div>
      </div>
      {card.note && (
        <div className="mt-1.5 text-[11px] text-foreground/75">
          <CardText text={card.note} />
        </div>
      )}
    </CardShell>
  )
}

/** Surface area and centre of mass, under a visible "details" button. */
function PartDetails({ card, comDetail }: { card: PartCardData; comDetail: string | null }) {
  const [open, setOpen] = useState(false)
  if (card.surface_area === undefined && !card.center_of_mass) return null
  return (
    <div className="mt-0.5">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="cad-icon-btn h-5 gap-1 px-0.5 text-[11px] text-muted-foreground"
      >
        {open ? <ChevronDown size={10} /> : <ChevronRight size={10} />}
        details
      </button>
      {open && (
        <div className="flex flex-col gap-y-0.5">
          {card.surface_area !== undefined && <KV label="surface area">{fmtNum(card.surface_area)} mm²</KV>}
          {card.center_of_mass && (
            <KV label="centre of mass">
              {card.center_of_mass.map(fmtNum).join(', ')} mm
              {comDetail && <span className="ml-1 text-muted-foreground/80">{comDetail}</span>}
            </KV>
          )}
        </div>
      )}
    </div>
  )
}

/** One label and its value, the label in a fixed column so a narrow card
 *  never pushes the unit onto its own line. */
function KV({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-baseline gap-2 text-[11px] leading-snug">
      <span className="w-[62px] shrink-0 text-muted-foreground">{label}</span>
      <span className="cad-readout min-w-0 text-foreground/90">{children}</span>
    </div>
  )
}

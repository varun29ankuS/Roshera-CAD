import { cn } from '@/lib/utils'
import { MARK_TONE, MARK_WORD, markMarkup, type StepMark } from '@/lib/step-marks'
import { STEP_ICON } from '@/lib/step-icons'
import { MODEL_GLYPHS } from '@/lib/model-glyphs'
import type { PlanOp } from '@/lib/blackboard-cards'
import { CommandIcon } from '@/components/commands/command-ui'
import { uiIcon } from '@/components/ui/icons'

/**
 * The state marks on screen (round B3, 2026-12-21; artwork and rules in
 * `lib/step-marks.ts`). Three sizes, one drawing:
 *   - `StateMark`: the mark alone -- leading a row with no operation icon (a
 *     question), at 16 px; a pip in the turn header's strip, heavy at 9 px;
 *   - `OpIcon` with `mark`: the operation's own ribbon icon with the mark as
 *     a 13 px corner badge on a halo the colour of the row under it.
 * The ongoing mark animates (four fixed frames) only when `animate` is set --
 * a row that is running NOW; a stored "running" row holds the half frame.
 */
export function StateMark({
  mark,
  size = 16,
  heavy = false,
  animate = false,
  className,
  label = true,
}: {
  mark: StepMark
  size?: number
  heavy?: boolean
  animate?: boolean
  className?: string
  /** Name the mark for a screen reader (off where the row already says it). */
  label?: boolean
}) {
  const anim = animate && mark === 'ongoing'
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      className={cn('block shrink-0 overflow-visible', MARK_TONE[mark], anim && 'mk-anim', className)}
      data-mark={mark}
      {...(label ? { role: 'img', 'aria-label': MARK_WORD[mark] } : { 'aria-hidden': true })}
      // Our own drawn marks (constants from lib/step-marks.ts), never payload text.
      dangerouslySetInnerHTML={{ __html: markMarkup(mark, { heavy, animate: anim }) }}
    />
  )
}

/** The mark as a corner badge: the heavy cut on a halo disc. */
function Badge({ mark, animate }: { mark: StepMark; animate: boolean }) {
  const anim = animate && mark === 'ongoing'
  return (
    <svg
      width={13}
      height={13}
      viewBox="-1.3 -1.3 18.6 18.6"
      className={cn('pointer-events-none absolute -right-[5px] -top-[6px] overflow-visible', MARK_TONE[mark], anim && 'mk-anim')}
      data-badge={mark}
      aria-hidden
      dangerouslySetInnerHTML={{
        __html: `<circle cx="8" cy="8" r="9.2" style="fill:var(--halo,var(--card))"/>${markMarkup(mark, { heavy: true, animate: anim })}`,
      }}
    />
  )
}

const UI_ICONS = Object.fromEntries(
  Object.values(STEP_ICON)
    .filter((r): r is { ui: Parameters<typeof uiIcon>[0] } => 'ui' in r)
    .map((r) => [r.ui, uiIcon(r.ui)]),
)

/**
 * The row's 18 px icon cell: the operation's ribbon icon (one picture per
 * operation, the same as the ribbon) with its state badge. A planned or
 * skipped step's icon is faint: nothing has been made yet.
 */
export function OpIcon({
  op,
  mark,
  animate = false,
  faint = false,
}: {
  op: PlanOp
  mark?: StepMark
  animate?: boolean
  faint?: boolean
}) {
  let icon: React.ReactNode
  if (op === 'ask') {
    // A question has no operation icon: its mark leads the row.
    return (
      <span className="relative flex h-[18px] w-[18px] shrink-0 items-center justify-center">
        <StateMark mark={mark ?? 'wait'} size={16} animate={animate} label={false} />
      </span>
    )
  }
  const ref = STEP_ICON[op]
  if ('command' in ref) icon = <CommandIcon id={ref.command} size={18} />
  else if ('solid' in ref) {
    icon = (
      <svg
        width={18}
        height={18}
        viewBox="0 0 24 24"
        aria-hidden="true"
        className="shrink-0"
        // Our own drawn glyph (a constant, never text from a payload).
        dangerouslySetInnerHTML={{ __html: MODEL_GLYPHS[ref.solid] }}
      />
    )
  } else {
    const Icon = UI_ICONS[ref.ui]
    icon = <Icon size={16} className="text-muted-foreground" />
  }
  return (
    <span className="relative flex h-[18px] w-[18px] shrink-0 items-center justify-center">
      <span className={cn('flex', faint && 'opacity-[0.38] grayscale-[0.75]')}>{icon}</span>
      {mark && <Badge mark={mark} animate={animate} />}
    </span>
  )
}

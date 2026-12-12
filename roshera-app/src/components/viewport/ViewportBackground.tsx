/**
 * The viewport's background, drawn by the renderer itself.
 *
 * The canvas used to be transparent over a CSS background. The scene is
 * drawn into a linear buffer and encoded to sRGB after blending (the
 * SelectionOutline EffectComposer's output pass), so every see-through
 * object -- the grid, the sketch plane's tint, the datum planes -- blended
 * against "nothing" in linear light and was then encoded, which brightens a
 * faint value several times over (measured 2026-12-12: a 4 % blue tint on
 * the sketch plane turned the whole view rgb(44, 65, 100); a 5 % white grid
 * line showed at ~20 %). With the background in the render, they blend
 * against what is really behind them, in linear light, as a CAD viewport
 * on an sRGB target does.
 *
 * The colour is the `--cad-viewport-bg` token, re-read on a theme switch.
 */

import { useEffect } from 'react'
import { useThree } from '@react-three/fiber'
import { resolveCssVar } from '@/lib/css-color'
import { useThemeStore } from '@/stores/theme-store'

export function ViewportBackground() {
  const scene = useThree((s) => s.scene)
  const invalidate = useThree((s) => s.invalidate)
  const theme = useThemeStore((s) => s.theme)

  useEffect(() => {
    // `resolveCssVar` hands over the token's sRGB bytes; the scene works in
    // linear light, so convert once here.
    const bg = resolveCssVar('--cad-viewport-bg').color.clone().convertSRGBToLinear()
    const previous = scene.background
    scene.background = bg
    invalidate()
    return () => {
      scene.background = previous
      invalidate()
    }
  }, [scene, invalidate, theme])

  return null
}

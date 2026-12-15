// Run: node --experimental-strip-types --test test/film-strip-labels.test.mjs
//
// Sketch audit 2026-12-14: the history strip read "Sketch…", "Extrud…" -- a
// 52 px clip cut every name past eight letters. A clip is 64 px and its name
// wraps onto up to two lines instead of being cut.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const strip = readFileSync(new URL('../src/components/panels/FilmStrip.tsx', import.meta.url), 'utf8')

test('a history clip is wide enough for a step name, which wraps rather than being cut', () => {
  const px = Number(strip.match(/const CLIP_PX = (\d+)/)?.[1])
  assert.ok(px >= 64, `clip ${px} px`)
  assert.match(strip, /const FRAME_PITCH = CLIP_PX \+ 8/, 'dragging steps by the clip, so the playhead stays on the clips')
  assert.match(strip, /width: CLIP_PX/)
  assert.match(strip, /'line-clamp-2 w-full break-words text-center/)
  assert.doesNotMatch(strip, /'w-full truncate text-center/)
})

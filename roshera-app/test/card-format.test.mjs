// Run: node --experimental-strip-types --test test/card-format.test.mjs
//
// B0 defect 4 (2026-12-21): the Part card and the certificate printed a
// plate's volume as "1.45e+5 mm³". Engineers read 144 853 mm³: large values
// are written in full, grouped in threes; only tiny ones keep the exponent.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { fmtNum } from '../src/components/panels/cards/format.ts'

const THIN = ' '

test('a large value is written in full, grouped in threes', () => {
  assert.equal(fmtNum(144853), `144${THIN}853`)
  assert.equal(fmtNum(312000.4), `312${THIN}000`)
  assert.equal(fmtNum(1234567), `1${THIN}234${THIN}567`)
  assert.equal(fmtNum(-250000), `-250${THIN}000`)
})

test('ordinary values keep five significant figures, no float noise', () => {
  assert.equal(fmtNum(1.137), '1.137')
  assert.equal(fmtNum(25310), '25310')
  assert.equal(fmtNum(0.1 + 0.2), '0.3')
  assert.equal(fmtNum(0), '0')
})

test('a tiny value keeps its exponent', () => {
  assert.equal(fmtNum(0.00001), '1.00e-5')
})

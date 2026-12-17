// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors
// Run with: node --test views/test
import test from 'node:test'
import assert from 'node:assert/strict'
import { itemOf, namesBody, problemText, settingsBody } from '../shared/dialog.js'

test('the item comes from params.item', () => {
  assert.equal(itemOf({ item: 'item-7' }), 'item-7')
  assert.equal(itemOf({ item: 12 }), '12')
  assert.equal(itemOf({}), '')
  assert.equal(itemOf(undefined), '')
})

test('settings are sent as the three choices, empty for the default', () => {
  assert.deepEqual(settingsBody({ playMode: 'menu' }), { content: '', playMode: 'menu', insertFx: '' })
})

test('names are trimmed and empty ones dropped', () => {
  const body = namesBody({
    titles: [{ ttn: 1, value: '  The Film ' }, { ttn: 2, value: '   ' }, { ttn: 3, value: '' }],
    scenes: [{ ttn: 1, n: 1, value: ' Opening' }, { ttn: 1, n: 2, value: '' }, { ttn: 1, n: 3, value: 'Chase' }],
  })
  assert.deepEqual(body, { titles: { 1: 'The Film' }, chapters: { 1: { 1: 'Opening', 3: 'Chase' } } })
})

test('a form with no names gives empty maps', () => {
  assert.deepEqual(namesBody({ titles: [{ ttn: 1, value: ' ' }], scenes: [] }), { titles: {}, chapters: {} })
})

test('403 and 422 are worded plainly', () => {
  assert.equal(problemText({ message: 'Forbidden', problem: { status: 403 } }), 'Only an administrator can change this.')
  assert.equal(problemText({ message: "That isn't a choice", problem: { status: 422, detail: 'playMode' } }), "That isn't a choice (playMode)")
  assert.equal(problemText({ message: 'Down', problem: { status: 500 } }), 'Down')
  assert.equal(problemText(undefined), 'Something went wrong.')
})

// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors
// The old "show the remote for discs" switch is moved once into the viewing settings.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { moveOldRemote } from './oldRemote.ts'

const store = (init = {}) => {
  const m = new Map(Object.entries(init))
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k), m }
}

test('the old switch, on, becomes the remote in the viewing settings, and is gone', () => {
  const s = store({ 'wms.remote.dvd': '1', 'wms.view': JSON.stringify({ seekBar: false }) })
  moveOldRemote(s)
  assert.deepEqual(JSON.parse(s.getItem('wms.view')), { seekBar: false, remote: true })
  assert.equal(s.getItem('wms.remote.dvd'), null)
})

test('a remote already chosen in the viewing settings wins over the old switch', () => {
  const s = store({ 'wms.remote.dvd': '1', 'wms.view': JSON.stringify({ remote: false }) })
  moveOldRemote(s)
  assert.deepEqual(JSON.parse(s.getItem('wms.view')), { remote: false })
  assert.equal(s.getItem('wms.remote.dvd'), null)
})

test('the old switch, off, only goes away', () => {
  const s = store({ 'wms.remote.dvd': '0' })
  moveOldRemote(s)
  assert.equal(s.getItem('wms.view'), null)
  assert.equal(s.m.size, 0)
})

test('nothing saved, nothing written', () => {
  const s = store()
  moveOldRemote(s)
  assert.equal(s.m.size, 0)
})

test('broken saved settings or storage that throws are left alone', () => {
  const s = store({ 'wms.remote.dvd': '1', 'wms.view': '{not json' })
  moveOldRemote(s)
  assert.equal(s.getItem('wms.remote.dvd'), null)
  assert.equal(s.getItem('wms.view'), '{not json')
  assert.doesNotThrow(() => moveOldRemote({ getItem() { throw new Error('blocked') }, setItem() {}, removeItem() {} }))
  assert.doesNotThrow(() => moveOldRemote(undefined))
})

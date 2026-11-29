// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors
// Before the viewing settings existed, whether the disc remote showed was its own switch in the
// browser ('wms.remote.dvd'). 0.9.0 moves it once into the viewing settings for every video
// ('wms.view', the app's player/viewPrefs), unless a remote was already chosen there, and
// deletes it. This file goes in 0.9.1 (WittyDisc#24).

type Storage = Pick<globalThis.Storage, 'getItem' | 'setItem' | 'removeItem'>

const OLD = 'wms.remote.dvd'
const VIEW = 'wms.view'

export function moveOldRemote(s: Storage | undefined = globalThis.localStorage) {
  try {
    if (!s) return
    const old = s.getItem(OLD)
    if (old === null) return
    s.removeItem(OLD)
    if (old !== '1') return
    const raw = s.getItem(VIEW)
    const view = raw ? JSON.parse(raw) : {}
    if (!view || typeof view !== 'object' || 'remote' in view) return
    s.setItem(VIEW, JSON.stringify({ ...view, remote: true }))
  } catch { /* storage that can't be read or written keeps the defaults */ }
}

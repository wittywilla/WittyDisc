// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

// What the two disc dialogs share: reading the item and the theme from the host, turning the form into the body of
// a save, and saying what went wrong in plain words. The functions up to `mount` are pure (no DOM, no bridge), so
// `node --test views/test` runs them.

/** The item the dialog was opened for: the host gives it as `params.item`. */
/** A theme token's name as a CSS variable: onAccent becomes on-accent. */
export function cssName(name) {
  return name.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)
}

export function itemOf(params) {
  const item = params?.item
  return typeof item === 'string' || typeof item === 'number' ? String(item) : ''
}

/** A trimmed name, or '' when there is nothing to keep. */
export function clean(value) {
  return String(value ?? '').trim()
}

/** The body of the Disc settings save: the three choices, as the routes want them. */
export function settingsBody(values) {
  return { content: values.content ?? '', playMode: values.playMode ?? '', insertFx: values.insertFx ?? '' }
}

/**
 * The body of the names save, from what the form holds: `titles` is [{ ttn, value }] and `scenes` is
 * [{ ttn, n, value }]. Names are trimmed and empty ones left out, so clearing a box gives its placeholder back.
 */
export function namesBody({ titles = [], scenes = [] }) {
  const body = { titles: {}, chapters: {} }
  for (const t of titles) {
    const name = clean(t.value)
    if (name) body.titles[String(t.ttn)] = name
  }
  for (const s of scenes) {
    const name = clean(s.value)
    if (!name) continue
    ;(body.chapters[String(s.ttn)] ||= {})[String(s.n)] = name
  }
  return body
}

/** What to tell the person about a failed call. 403 and 422 are said plainly; the rest as the host worded it. */
export function problemText(e) {
  const status = e?.problem?.status
  const detail = e?.problem?.detail
  if (status === 403) return 'Only an administrator can change this.'
  const text = e?.message || 'Something went wrong.'
  if (status === 422) return detail ? `${text} (${detail})` : text
  return text
}

/** Puts the host's theme on the page: its mode, and each design token as a CSS variable (`--<token>`). */
export function applyTheme(root, theme) {
  if (!theme) return
  root.dataset.mode = theme.mode === 'dark' ? 'dark' : 'light'
  for (const [name, value] of Object.entries(theme.tokens ?? {})) {
    // The host's names are camelCase (onAccent); as CSS variables they are kebab-case (--on-accent), as bridge.js
    // sets them. The radius is a number of pixels.
    if (!/^[a-z][a-z0-9]*$/i.test(name)) continue
    const css = name === 'radius' && typeof value === 'number' ? `${value}px` : String(value)
    root.style.setProperty(`--${cssName(name)}`, css)
  }
}

/** A DOM element with attributes and children, so the views need no template engine. */
export function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag)
  for (const [k, v] of Object.entries(attrs)) {
    if (v === false || v == null) continue
    if (k === 'text') el.textContent = v
    else el.setAttribute(k, v === true ? '' : v)
  }
  el.append(...children.filter(Boolean))
  return el
}

/**
 * Connects to the host and runs a dialog: `build(ctx)` fills `ctx.body` and returns `{ save? }`, where `save()`
 * answers the body of the PUT. The footer has Cancel and Save, or only Close when the form can't be edited.
 */
export async function mount({ connect, operation, saveOperation, build }) {
  const root = document.documentElement
  const body = document.getElementById('body')
  const status = document.getElementById('status')
  const foot = document.getElementById('foot')
  const say = (text) => (status.textContent = text)
  let witty
  try {
    witty = await connect()
  } catch (e) {
    say(problemText(e))
    return
  }
  applyTheme(root, witty.hello.theme)
  witty.on('theme.changed', (theme) => applyTheme(root, theme))
  const item = itemOf(witty.params)
  const close = (result) => witty.close(result).catch(() => {})
  document.addEventListener('keydown', (e) => e.key === 'Escape' && close())
  if (!item) return say('This dialog needs a disc to work on.')
  let form
  try {
    form = await witty.call(operation, { path: { item } })
  } catch (e) {
    return say(problemText(e))
  }
  document.title = form.title
  document.getElementById('title').textContent = form.title
  const ui = build(form)
  body.removeAttribute('aria-busy')
  const cancel = h('button', { type: 'button', text: form.editable ? 'Cancel' : 'Close' })
  cancel.addEventListener('click', () => close())
  if (form.editable) {
    const save = h('button', { type: 'submit', class: 'primary', text: ui.saveLabel ?? 'Save' })
    foot.append(cancel, save)
    document.getElementById('form').addEventListener('submit', async (e) => {
      e.preventDefault()
      save.disabled = true
      say('')
      try {
        await witty.call(saveOperation, { path: { item }, body: ui.save() })
        await close({ saved: true })
      } catch (err) {
        say(problemText(err))
        save.disabled = false
      }
    })
  } else {
    foot.append(cancel)
    say('Only an administrator can change this.')
  }
  ;(body.querySelector('input:not([disabled])') ?? cancel).focus()
}

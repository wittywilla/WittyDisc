// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

// The view bridge: how a module's page talks to the app around it. The page holds no token. It
// asks, and the host makes the call as the person looking at it.

/**
 * A bookmark, highlight or ink stroke. `chapter` is a chapter in an EPUB and a page in a PDF or a comic.
 * @typedef {{ id: number, kind: 'bookmark' | 'highlight' | 'ink', chapter: number, pos: number, quote: string, prefix: string, suffix: string, color: string, note: string, data?: string, created: number }} Ann
 */
/**
 * What a reader shows about its book.
 * @typedef {{ title: string, author?: string, year?: number | null }} BookMeta
 */
/**
 * What a reader view is given in `witty.params` when the host opens it for an item.
 * @typedef {{ item: string, format: string, reading?: 'ltr' | 'rtl' | 'webtoon', start: number, key: string, book: BookMeta }} ReaderParams
 */
/** @typedef {{ chapter: number, snippet: string, quote: string, prefix: string }} SearchHit */
/** @typedef {{ word?: string, phonetic?: string, meanings?: { partOfSpeech: string, definitions: { definition: string, example?: string }[] }[] }} Definition */
/** @typedef {{ pages?: number, spine?: string[], toc?: { title: string, href: string }[], words?: number[] }} ReaderInfo */

/** What `connect()` answers. @typedef {Awaited<ReturnType<typeof connect>>} Witty */

/** An error of a call, with the problem the host or module gave. */
export class WittyError extends Error {
  /** @param {{ message: string, data?: { code: string, status: number, fix?: string } }} e */
  constructor(e) {
    super(e.message)
    this.name = 'WittyError'
    this.problem = e.data
  }
}

/**
 * Connects to the host. It fails after `timeout` milliseconds, which is what happens when the page
 * isn't in a host's frame.
 */
export async function connect({ timeout = 10000 } = {}) {
  const port = await new Promise((resolve, reject) => {
    const late = setTimeout(() => {
      removeEventListener('message', heard)
      reject(new WittyError({ message: "No host answered. Open this page with: witty dev" }))
    }, timeout)
    const heard = (e) => {
      if (e.source !== parent || e.data?.witty !== 7 || !e.ports[0]) return
      clearTimeout(late)
      removeEventListener('message', heard)
      resolve(e.ports[0])
    }
    addEventListener('message', heard)
  })

  let last = 0
  const waiting = new Map()
  const listeners = new Map()
  port.onmessage = ({ data: m }) => {
    if (m?.jsonrpc !== '2.0') return
    if (m.method) {
      for (const f of listeners.get(m.method) ?? []) f(m.params)
      return
    }
    const w = waiting.get(m.id)
    if (!waiting.delete(m.id)) return
    if (m.error) w.reject(new WittyError(m.error))
    else w.resolve(m.result)
  }
  const ask = (method, params) =>
    new Promise((resolve, reject) => {
      const id = ++last
      waiting.set(id, { resolve, reject })
      port.postMessage({ jsonrpc: '2.0', id, method, ...(params && { params }) })
    })

  const hello = await ask('hello')
  return {
    /** Who is looking, in which language and theme, and what opened the view. */
    hello,
    /**
     * What the page that placed the view gave it, such as `{ library: "12" }`: an object of at
     * most 16 KB, empty when nothing was given.
     * @type {Record<string, unknown>}
     */
    params: hello.params ?? {},
    /** Calls one of the module's own routes, by its operationId. */
    call: (operation, { path, query, body } = {}) =>
      ask('call', { operation, ...(path && { path }), ...(query && { query }), ...(body !== undefined && { body }) }),
    /** Opens another page, view, item or library in the app. */
    navigate: (to) => ask('navigate', to),
    /** Plays an item. */
    play: (item, position) => ask('play', { item, ...(position !== undefined && { position }) }),
    /** Shows a short message in the app. */
    notify: (text, tone = 'info') => ask('notify', { text: String(text).slice(0, 200), tone }),
    /**
     * The address of an item's picture, to use as an image's `src`: `{ url }`. It works for at
     * most 10 minutes, for this person only, and only if they may see the item; ask again when
     * it has run out. `kind` is "primary" (the default), "backdrop" or "thumb", and `width` at
     * most 4096. `kind: 'motion'` is the item's motion clip (a live photo's video), to use as a
     * `<video>`'s `src` (`width` is ignored); an item with no clip is answered with an error
     * (code WM4008), so a view can leave its Live button out.
     * @param {string} item
     * @param {{ kind?: 'primary' | 'backdrop' | 'thumb' | 'motion', width?: number }} [opts]
     * @returns {Promise<{ url: string }>}
     */
    image: (item, { kind, width } = {}) =>
      ask('image', { item, ...(kind && { kind }), ...(width !== undefined && { width: Math.min(4096, Math.max(1, Math.round(width))) }) }),
    /** Asks for a height, for a view inside another page. */
    resize: (height) => ask('resize', { height: Math.round(height) }),
    /**
     * Closes the view. A view that gives something (`views.<name>.gives` in the manifest) says
     * what it gave as `result`: any JSON, at most 64 KB written out, which the host hands to
     * whoever opened the view. A view that gives `"folders"` closes with `{ folders: [paths] }`.
     * @param {unknown} [result]
     */
    close: (result) => {
      if (result === undefined) return ask('close')
      if (new TextEncoder().encode(JSON.stringify(result) ?? '').length > 65536) return Promise.reject(new WittyError({ message: 'The result is more than 64 KB' }))
      return ask('close', { result })
    },
    /**
     * Saves a file the view made (a CSV, a JSON export) for the person looking. A view's frame
     * can't download anything itself, so the host does: it asks the person where to put the file,
     * or downloads it under this name. `text` is at most 8 MB. Answers `{ saved }`, which is false
     * when the person said no.
     * @param {string} name a file name with no folder, at most 120 characters
     * @param {string} type a media type, such as "text/csv; charset=utf-8"
     * @param {string} text
     * @returns {Promise<{ saved: boolean }>}
     */
    save: (name, type, text) => {
      if (new TextEncoder().encode(String(text)).length > 8 * 1024 * 1024) return Promise.reject(new WittyError({ message: 'The file is more than 8 MB' }))
      return ask('save', { name, type, text: String(text) })
    },
    /**
     * The calls of a reader view, one the host opened for a book (named in `extends.readers`; see
     * `witty.params`: `{ item, format, reading?, start, key, book }`). They are about that book
     * only, and a view that isn't a reader, or a book its entry doesn't claim, is answered with an
     * error (code WM4015 or WM4019). Addresses are short-lived and for one page, chapter or file:
     * ask again when one has run out.
     */
    reader: {
      /** What the book has: a comic's `pages`; an EPUB's `spine` (the paths `chapter` takes), `toc` and `words` per chapter. @returns {Promise<ReaderInfo>} */
      info: () => ask('reader.info'),
      /**
       * A comic page's picture, counting from 0: `{ url }` for an `<img>`, good for 10 minutes.
       * @param {number} n
       * @returns {Promise<{ url: string }>}
       */
      page: (n) => ask('reader.page', { n }),
      /**
       * The book's file: `{ url, size }`. `fetch` or pdf.js reads it, with range requests, for an
       * hour. Only addresses of the host are in the view's `connect-src`.
       * @returns {Promise<{ url: string, size: number }>}
       */
      file: () => ask('reader.file'),
      /**
       * An EPUB chapter's HTML, which the host has made safe (no script, no frames, no handlers),
       * by its path in `info().spine`: `{ url }`, good for 10 minutes. `fetch` the text and put it in the view's own
       * document, in a shadow root: a nested frame, even from `srcdoc`, is another origin the view can't read into.
       * @param {string} path
       * @returns {Promise<{ url: string }>}
       */
      chapter: (path) => ask('reader.chapter', { path }),
      /**
       * Finds text in an EPUB, at most 200 hits.
       * @param {string} q
       * @returns {Promise<{ hits: SearchHit[] }>}
       */
      search: (q) => ask('reader.search', { q }),
      annotations: {
        /** This person's annotations in this book. @returns {Promise<{ annotations: Ann[] }>} */
        list: () => ask('reader.annotations.list'),
        /**
         * Adds one. The host makes its `id` and `created`. At most 10,000 per book and person, and
         * `data` (ink) at most 256 KB; over that is WM4018.
         * @param {Partial<Omit<Ann, 'id' | 'created'>> & { kind: Ann['kind'] }} annotation
         * @returns {Promise<{ annotation: Ann }>}
         */
        add: (annotation) => ask('reader.annotations.add', { annotation }),
        /**
         * @param {number} id
         * @param {Partial<Omit<Ann, 'id' | 'kind' | 'created'>>} patch
         * @returns {Promise<{}>}
         */
        update: (id, patch) => ask('reader.annotations.update', { id, patch }),
        /** @param {number} id @returns {Promise<{}>} */
        remove: (id) => ask('reader.annotations.remove', { id }),
      },
      /**
       * Saves where the person is: the chapter or page plus how far into it as a fraction (it is
       * `params.start` next time), and how many there are. The host keeps every call, so the view
       * debounces.
       * @param {number} position
       * @param {number} total
       * @returns {Promise<{}>}
       */
      progress: (position, total) => ask('reader.progress', { position, total }),
      /**
       * A word's definitions. A host with no dictionary answers with an error (code WM4017): leave
       * the define button out then.
       * @param {string} word
       * @returns {Promise<{ definitions: Definition[] }>}
       */
      define: (word) => ask('reader.define', { word }),
      settings: {
        /** The reader settings of this person, shared by every reader module. @returns {Promise<{ values: Record<string, unknown> }>} */
        get: () => ask('reader.settings.get'),
        /**
         * Saves them: at most 16 KB written out. They replace what was saved.
         * @param {Record<string, unknown>} values
         * @returns {Promise<{}>}
         */
        save: (values) => {
          if (new TextEncoder().encode(JSON.stringify(values) ?? '').length > 16 * 1024) return Promise.reject(new WittyError({ message: 'The settings are more than 16 KB' }))
          return ask('reader.settings.save', { values })
        },
      },
      /**
       * A line for the host's log about the reader. `message` is at most 200 characters (longer is
       * cut) and fixed text, such as "a chapter could not be loaded": never anything from the book,
       * and never an address, which has a ticket in it.
       * @param {'error' | 'warn' | 'info'} level
       * @param {string} message
       * @param {{ stack?: string, page?: string }} [detail]
       * @returns {Promise<{}>}
       */
      report: (level, message, detail) =>
        ask('reader.report', { level, message: String(message).slice(0, 200) || '-', ...(detail && { detail: { ...(detail.stack !== undefined && { stack: String(detail.stack).slice(0, 2000) }), ...(detail.page !== undefined && { page: String(detail.page).slice(0, 64) }) } }) }),
    },
    /** Hears theme.changed, visibility, back or message. Returns a function that stops it. */
    on(name, f) {
      if (!listeners.has(name)) listeners.set(name, new Set())
      listeners.get(name).add(f)
      return () => listeners.get(name).delete(f)
    },
  }
}

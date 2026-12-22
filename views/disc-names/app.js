import { connect } from './witty.js'
import { h, mount, namesBody } from './dialog.js'

// One text box per name: the film, then its scenes, then the bonus titles. A box left empty keeps its placeholder.
mount({
  connect,
  operation: 'discNamesDialog',
  saveOperation: 'discNamesSave',
  build(form) {
    const body = document.getElementById('body')
    const boxes = []
    const field = (id, label, entry, extra) => {
      const input = h('input', { type: 'text', id, value: entry.name ?? '', placeholder: entry.placeholder, maxlength: 200, autocomplete: 'off' })
      input.readOnly = !form.editable
      boxes.push({ input, ...extra })
      return h('div', { class: 'row' }, h('label', { class: 'name', for: id, text: label }), input)
    }
    body.append(h('p', { class: 'desc', text: form.description }))
    const film = form.film
    if (film) {
      body.append(field(`title-${film.ttn}`, film.label, film, { ttn: film.ttn }))
      const scenes = h('fieldset', {}, h('legend', { text: 'Scenes' }))
      for (const s of film.scenes) scenes.append(field(`scene-${film.ttn}-${s.n}`, `Scene ${s.n}`, s, { ttn: film.ttn, n: s.n }))
      if (film.scenes.length) body.append(scenes)
    }
    if (form.bonus.length) {
      const bonus = h('fieldset', {}, h('legend', { text: 'Bonus titles' }))
      for (const t of form.bonus) bonus.append(field(`title-${t.ttn}`, t.label, t, { ttn: t.ttn }))
      body.append(bonus)
    }
    return {
      saveLabel: 'Save names',
      save: () =>
        namesBody({
          titles: boxes.filter((b) => b.n === undefined).map((b) => ({ ttn: b.ttn, value: b.input.value })),
          scenes: boxes.filter((b) => b.n !== undefined).map((b) => ({ ttn: b.ttn, n: b.n, value: b.input.value })),
        }),
    }
  },
})

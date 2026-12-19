import { connect } from './witty.js'
import { h, mount, settingsBody } from './dialog.js'

// Each field of the dialog is a group of radio buttons: every choice is on screen and one key press away.
mount({
  connect,
  operation: 'discSettingsDialog',
  saveOperation: 'discSettingsSave',
  build(form) {
    const body = document.getElementById('body')
    for (const f of form.fields) {
      const hint = f.hint && h('p', { class: 'hint', id: `hint-${f.id}`, text: f.hint })
      const set = h('fieldset', { ...(hint && { 'aria-describedby': hint.id }) }, h('legend', { text: f.label }), hint)
      for (const o of f.options) {
        const id = `${f.id}-${o.value || 'default'}`
        const input = h('input', { type: 'radio', name: f.id, id, value: o.value })
        input.checked = (form.values[f.id] ?? '') === o.value
        input.disabled = !form.editable
        set.append(h('div', { class: 'choice' }, input, h('label', { for: id, text: o.label })))
      }
      body.append(set)
    }
    return {
      save: () => settingsBody(Object.fromEntries(form.fields.map((f) => [f.id, document.querySelector(`input[name="${f.id}"]:checked`)?.value ?? '']))),
    }
  },
})

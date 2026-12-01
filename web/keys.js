// @ts-check
// The keyboard, typing first: the selected card's response box always has focus, so no plain key is a shortcut.
// ⌃j/⌃k move between projects (those without cards too, to message them) and ⌃h/⌃l through the selected one's
// queue, taking focus along (each card keeps its draft). ↵ sends back (⇧↵ is a new line), ⌃o opens the link, ⌃u
// unfolds the earlier conversation, ⌃m opens the box for a message to the selected project, ⌃/ shows the keys.
// The help in index.html lists the same keys.

import { browse, markCurrent, move, sendBack, toggleEarlier } from './app.js'
import { $, CTRL, cardEl, responseBox, targetOf } from './dom.js'
import { completion } from './defer.js'
import { lockBump } from './lock.js'
import { closeSay, openSay, sendMessage } from './say.js'
import { idleProject, selectedCard, selectedProject, state } from './state.js'

/** @type {Record<string, () => unknown>} what each key does with Control held, also while typing */
const CONTROL_KEYS = {
  j: () => move(1),
  k: () => move(-1),
  l: () => browse(1),
  h: () => browse(-1),
  u: () => { const id = selectedCard(); if (id) toggleEarlier(id) }, // the selected card's earlier conversation
  o: () => { /** @type {HTMLElement | null | undefined} */ (cardEl(selectedCard())?.querySelector('[data-open]'))?.click() }, // only a selected card's link
  '/': () => setHelp(!helpOpen()),
  m: () => (state.composing ? closeSay() : openSay(selectedProject() ?? state.plate?.projects[0]?.id)), // again: close
}
/** What still works while a card holds the plate: its link, its conversation, the help. */
const WHILE_LOCKED = 'ou/'

document.addEventListener('keydown', (ev) => {
  const target = /** @type {HTMLElement | null} */ (targetOf(ev))
  if (ev.ctrlKey && !ev.metaKey && !ev.altKey) {
    const key = ev.key.toLowerCase()
    const fn = CONTROL_KEYS[key]
    if (!fn) return
    ev.preventDefault()
    if (state.locked && !WHILE_LOCKED.includes(key)) return lockBump()
    fn()
    return
  }
  if (helpOpen()) { if (ev.key === 'Escape') { ev.preventDefault(); setHelp(false) } return }
  const say = target?.dataset?.say
  if (say) {
    if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); sendMessage(say) }
    if (ev.key === 'Escape') { ev.preventDefault(); closeSay() }
    return
  }
  const box = /** @type {HTMLElement | null | undefined} */ (target?.closest('[data-response]'))
  const id = box?.dataset.response
  if (id) {
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) { ev.preventDefault(); sendBack(id) }
    const rest = ev.key === 'Tab' && !ev.shiftKey && completion(id)
    if (rest) { ev.preventDefault(); document.execCommand('insertText', false, rest) } // insertText: ⌘z takes it back
    return
  }
  if (ev.key.length !== 1 || ev.metaKey || ev.ctrlKey) return
  // a project without cards is selected: typing starts a message to it (the key lands in the new box)
  const idle = idleProject()
  if (idle) return openSay(idle)
  // focus was somewhere else (a click on the page): a printable key brings it back, and lands in the box
  responseBox(selectedCard())?.focus()
})

export const helpOpen = () => $('#help').classList.contains('open')

/** @param {boolean} open */
function setHelp(open) {
  $('#help').classList.toggle('open', open)
  $('#help').inert = !open
  if (!open && state.plate) markCurrent()
}

setHelp(false)
$('#help').addEventListener('click', (ev) => { if (ev.target === $('#help')) setHelp(false) })
$('#keys').addEventListener('click', () => setHelp(true))
document.querySelectorAll('.ctrl').forEach((el) => { el.textContent = CTRL.replace('+', '') })

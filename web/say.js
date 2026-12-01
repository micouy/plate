// @ts-check
// Messages to a project: ⌃m (or its Message button) opens a box under the project's header; ↵ sends the message to
// every agent on the project, and a toast says whether any of them is listening. Sent messages don't stay on the
// page; a draft does while the box is closed.

import { markCurrent, refresh, render } from './app.js'
import { CTRL, api, cap, esc, sayBox, still, toast } from './dom.js'
import { shotsHtml } from './images.js'
import { sayKey, state } from './state.js'

/**
 * The box for a message to the project, while it is open.
 * @param {import('./state.js').Project} w
 */
export function sayHtml(w) {
  return state.composing === w.id
    ? `<div class="say"><div class="response-wrap has-cap"><input class="say-input" data-say="${esc(w.id)}" maxlength="240"
        placeholder="Message the agents on this project (paste images too)" aria-label="Message to the agents on ${esc(w.name)}" value="${esc(state.sayDrafts[w.id] || '')}">
        <kbd class="cap cap-close" aria-hidden="true">${CTRL}m esc</kbd>${cap('↵')}</div>${shotsHtml(sayKey(w.id))}</div>` : ''
}

/**
 * The message box unfolds under the project's header, and folds away again.
 * @param {HTMLElement | null | undefined} el
 * @param {boolean} open
 */
function unfold(el, open) {
  if (!el || still()) return Promise.resolve()
  const h = el.getBoundingClientRect().height
  const shut = { height: '0px', opacity: 0, marginTop: '0px' }
  const full = { height: `${h}px`, opacity: 1, marginTop: getComputedStyle(el).marginTop }
  el.style.overflow = 'hidden'
  el.classList.add('folding') // its keycaps would be clipped: they pop in once it is open
  return el.animate(open ? [shut, full] : [full, shut], { duration: 200, easing: 'cubic-bezier(.2, .8, .2, 1)', fill: 'forwards' })
    .finished.catch(() => {}).then(() => {
      if (!open) return
      el.getAnimations().forEach((a) => a.cancel())
      el.style.overflow = ''
      el.classList.remove('folding')
    })
}

/** @param {string} id */
const sayBlock = (id) => /** @type {HTMLElement | null | undefined} */ (sayBox(id)?.closest('.say'))

/** @param {string | null | undefined} id */
export function openSay(id) {
  if (!id || state.locked) return
  state.composing = id
  render()
  const box = sayBox(id)
  box?.focus()
  box?.setSelectionRange(box.value.length, box.value.length) // a draft goes on where it stopped
  unfold(sayBlock(id), true)
}

export async function closeSay() {
  const id = state.composing
  if (!id) return
  state.composing = null // live refreshes meanwhile render without it
  const block = sayBlock(id)
  if (block) { /** @type {HTMLElement | null} */ (document.activeElement)?.blur(); await unfold(block, false) }
  render()
  markCurrent()
}

/** @param {string} id the project's Message button: opens its box, or closes it when it is open */
export const toggleSay = (id) => (state.composing === id ? closeSay() : openSay(id))

/** @param {string} id */
export async function sendMessage(id) {
  const text = (state.sayDrafts[id] || '').trim()
  const images = (state.attached[sayKey(id)] || []).map((img) => img.id)
  if (!text && !images.length) return closeSay()
  try {
    const r = await api(`/api/projects/${encodeURIComponent(id)}/messages`, { json: { text, images } })
    delete state.sayDrafts[id]
    delete state.attached[sayKey(id)]
    const here = state.plate?.projects.find((w) => w.id === id)?.listening ?? []
    toast(here.length
      ? `Sent to ${here.length} listening agent${here.length === 1 ? '' : 's'}`
      : r.audience.length ? 'Sent. Nobody is listening now: the next agent that follows this project gets it'
        : 'Sent. No agent works on this project yet: the first one that follows it gets it')
    await closeSay()
    await refresh()
  } catch (e) {
    toast(/** @type {Error} */ (e).message, true)
  }
}

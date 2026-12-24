// @ts-check
// Plate web UI: plain ES modules, no build step. Re-fetches /api/plate whenever /api/stream reports a change.
//
// This module holds the page together: it fetches the plate, keeps the selection on something that is there,
// renders, and moves the selection. The rest is in its own modules:
// - state.js: the page's state and what follows from it
// - markup.js: the projects, stacks and cards, as markup
// - keys.js: the keyboard and its help
// - defer.js: a response that ends with "remind me …" defers the card
// - say.js: messages to a project
// - images.js: pasted and dropped images
// - lock.js: an overdue card takes over the plate
// - alerts.js, hot.js, icons.js, markdown.js, dom.js: notifications, hot reload, icons, card text, helpers
//
// Every front card carries its key caps; CSS shows them on the selected card (.current). Moving the selection only
// toggles classes, so the caps animate and nothing changes size.

import { cardsChanged, setupAlerts } from './alerts.js'
import { useVocabulary, deferInstead, paintMirror, scheduleRead, paintDefer } from './defer.js'
import { $, api, bump, cardEl, leave, replay, responseBox, sayBox, sendButton, still, targetOf, toast } from './dom.js'
import { takeSaved, watchUi } from './hot.js'
import { unattach } from './images.js'
import { helpOpen } from './keys.js'
import { reachable, updateLock } from './lock.js'
import { plateHtml } from './markup.js'
import { toggleSay, closeSay } from './say.js'
import {
  fronts, idleProject, latestAsk, normalizeSelection, openIds, projectOf, ready, selectCard, selectedCard,
  selectedProject, shown, state,
} from './state.js'

/** @typedef {import('./state.js').Plate} Plate */

// ------------------------------------------------------------------ rendering

/** Draw the state. It changes nothing but the page: refresh() and the actions settle the state first. */
export function render() {
  const plate = state.plate
  if (!plate) return
  // The box being typed into (a response or a message) survives the render: the new markup gets the live element
  // back, so the caret, the selection, undo and an unfinished IME composition stay as they were.
  const active = /** @type {HTMLTextAreaElement | HTMLInputElement | null} */ (document.activeElement)
  const typing = active?.matches?.('[data-response], [data-say]') ? active : null

  $('#list').innerHTML = plateHtml(plate)

  if (typing) {
    const fresh = typing.dataset.response ? responseBox(typing.dataset.response) : sayBox(typing.dataset.say)
    if (fresh) { fresh.replaceWith(typing); typing.focus({ preventScroll: true }) }
    if (typing.dataset.response) paintMirror(typing.dataset.response, /** @type {HTMLTextAreaElement} */ (typing)) // the new markup's mirror knew no caret
  }
  document.querySelectorAll('[data-response]').forEach((box) => grow(/** @type {HTMLTextAreaElement} */ (box)))
  fronts().forEach((c) => state.seen.add(c.id))
  markCurrent()
}

/** Show which card is selected, and whether its response box is being typed into, without re-rendering. */
export function markCurrent() {
  keepTyping()
  const card = selectedCard()
  document.querySelectorAll('.card').forEach((c) => c.classList.toggle('current', /** @type {HTMLElement} */ (c).dataset.card === card))
  // the selected project: its Message button shows its key
  const here = selectedProject()
  document.querySelectorAll('.project').forEach((s) => s.classList.toggle('current', /** @type {HTMLElement} */ (s).dataset.project === here))
}

/**
 * A card that replaced another of a different height grows or shrinks from the old height to its own.
 * @param {HTMLElement | null} card
 * @param {number | undefined} from
 */
function resizeFrom(card, from) {
  if (!card || !from || still()) return
  const to = card.getBoundingClientRect().height
  if (Math.abs(to - from) < 2) return
  // clip only what spills below the moving bottom edge: the keycaps stick out above and to the right
  card.style.clipPath = 'inset(-24px -32px -3px -32px)'
  card.animate([{ height: `${from}px` }, { height: `${to}px` }], { duration: 260, easing: 'cubic-bezier(.2, .8, .2, 1)' })
    .finished.catch(() => {}).then(() => { card.style.clipPath = '' })
}

// Text is being selected on the page (the mouse is down, or a selection outside the text boxes is left):
// taking focus back would clear it.
let pointerDown = false
document.addEventListener('pointerdown', () => { pointerDown = true }, true)
document.addEventListener('pointerup', () => { pointerDown = false }, true)
const selecting = () => pointerDown || (getSelection()?.type === 'Range' && !(/** @type {HTMLElement | null} */ (document.activeElement))?.dataset?.response)

// The selected card's response box always has focus, so typing always lands there. It leaves focus alone only
// while the help is open, text on the page is being selected, or a link or button of the page has it.
function keepTyping() {
  const active = /** @type {HTMLElement | null} */ (document.activeElement)
  if (idleProject()) { // a project without cards is selected: nothing to type into until its message box opens
    if (active?.dataset?.response) active.blur()
    return
  }
  const box = responseBox(selectedCard())
  if (!box || active === box || helpOpen() || selecting()) return
  if (active && active !== document.body && !active.dataset?.response) return
  box.focus({ preventScroll: true })
  box.setSelectionRange(box.value.length, box.value.length)
}

/** @param {HTMLTextAreaElement} box a response box is as tall as its text */
function grow(box) {
  box.style.height = 'auto'
  box.style.height = box.scrollHeight + 'px'
}

// ------------------------------------------------------------------ fetching

/**
 * While the page is open, projects with cards keep their places (the server orders them longest waiting first, and
 * a send back can change that), so what you were looking at does not jump away. New ones go last; a reload takes
 * the server's order again.
 * @param {Plate} next
 * @param {Plate | null} before
 * @returns {Plate}
 */
function steady(next, before) {
  if (!before) return next
  const was = new Map(before.projects.filter((w) => w.cards.length).map((w, i) => [w.id, i]))
  const waiting = next.projects.filter((w) => w.cards.length)
  /** @param {import('./state.js').Project} w */
  const rank = (w) => was.get(w.id) ?? was.size + waiting.indexOf(w)
  waiting.sort((a, b) => rank(a) - rank(b))
  return { ...next, projects: [...waiting, ...next.projects.filter((w) => !w.cards.length)] }
}

/**
 * Where the selection goes when card `id` closed between plate `before` and `after` (sent back here, from the CLI,
 * or cancelled by whoever asked): the nearest card of its queue that is still open, the later ones first; else the
 * shown card of the nearest project that still waits, the lower ones first.
 * @param {string} id
 * @param {Plate} before
 * @param {Plate} after
 * @returns {string | null}
 */
function successor(id, before, after) {
  const openNow = openIds(after)
  const waitingBefore = before.projects.filter((w) => w.cards.length)
  const k = waitingBefore.findIndex((w) => w.cards.some((c) => c.id === id))
  if (k < 0) return null
  const queue = waitingBefore[k].cards
  const i = queue.findIndex((c) => c.id === id)
  for (const c of [...queue.slice(i + 1), ...queue.slice(0, i).reverse()]) {
    if (openNow.has(c.id)) { state.shownIn[waitingBefore[k].id] = c.id; return c.id }
  }
  for (const w of [...waitingBefore.slice(k + 1), ...waitingBefore.slice(0, k).reverse()]) {
    const still = after.projects.find((x) => x.id === w.id)
    if (still?.cards.length) return shown(still).id
  }
  return null
}

/** @type {{ restore: ReturnType<typeof takeSaved> }} what the page before a hot reload saved, until the first fetch puts it back */
const reload = { restore: takeSaved() }

/** Fetch the plate, settle the selection on it, draw it, then tell the alerts and the lock. */
export async function refresh() {
  try {
    const before = state.plate
    const plate = steady(await api('/api/plate'), before)
    state.plate = plate
    const card = selectedCard()
    const moved = before && card && !openIds(plate).has(card) ? card : null
    if (moved && before) {
      const next = successor(moved, before, plate)
      state.selection = next ? { card: next } : null
    }
    normalizeSelection()
    render()
    if (moved) center(selectedCard())
    if (reload.restore) { restoreView(reload.restore); reload.restore = null }
    afterFetch(plate)
  } catch (e) {
    toast(/** @type {Error} */ (e).message, true)
  }
}

/**
 * The cards that arrived since the last fetch ring the alerts (silently while locked); then the lock looks again.
 * @param {Plate} plate
 */
function afterFetch(plate) {
  const cards = plate.projects.flatMap((w) => w.cards.map((c) => ({ ...c, task: latestAsk(c), project_name: w.name })))
  const arrived = state.known ? cards.filter((c) => !state.known?.has(c.id)) : []
  state.known = new Set(cards.map((c) => c.id))
  cardsChanged(plate.open, state.locked ? [] : arrived, pick)
  updateLock()
}

// ------------------------------------------------------------------ moving the selection

/** @param {string | null} id the selected card sits in the middle of the screen */
const center = (id) => cardEl(id)?.scrollIntoView({ block: 'center', behavior: 'smooth' })

/** @param {string} id */
function focusCard(id) {
  selectCard(id)
  markCurrent()
  center(id)
}

/**
 * ⌃h/⌃l: show the previous / next card of the selected project's queue, wrapping around at either end; it slides
 * in from that side and grows or shrinks to its own height.
 * @param {1 | -1} step
 */
export function browse(step) {
  if (state.composing) closeSay()
  const current = selectedCard()
  const project = current && projectOf(current)
  if (!current || !project) return
  const el = cardEl(current)
  const n = project.cards.length
  if (n < 2) return bump(el, step > 0 ? 'r' : 'l') // nothing else in the queue
  const i = project.cards.findIndex((c) => c.id === current)
  const next = project.cards[(i + step + n) % n]
  const from = el?.getBoundingClientRect().height
  state.shownIn[project.id] = next.id
  selectCard(next.id)
  state.seen.add(next.id)
  render()
  const card = cardEl(next.id)
  card?.classList.add(step > 0 ? 'from-right' : 'from-left')
  resizeFrom(card, from)
  center(next.id)
}

/** @param {string} id from a notification or the lock: show that card on top of its stack and select it */
export function pick(id) {
  const project = projectOf(id)
  if (!project) return
  state.shownIn[project.id] = id
  state.seen.add(id)
  selectCard(id)
  render()
  center(id)
}

/**
 * ⌃j/⌃k: the next / previous project, those without cards included (to message them); with cards, the shown one
 * is selected.
 * @param {1 | -1} step
 */
export function move(step) {
  const list = state.plate?.projects ?? []
  if (!list.length) return
  if (state.composing) closeSay() // moving on drops the message box (its draft stays)
  const i = list.findIndex((w) => w.id === selectedProject())
  const next = list[Math.max(0, Math.min(list.length - 1, (i < 0 ? 0 : i) + step))]
  if (next.cards.length) return focusCard(shown(next).id)
  state.selection = { project: next.id }
  markCurrent()
  document.querySelector(`[data-project="${CSS.escape(next.id)}"]`)?.scrollIntoView({ block: 'center', behavior: 'smooth' })
}

/**
 * ⌃u on a card: unfold its conversation; again, read further up it a screen at a time; once its start shows, fold
 * it again, back at your response box. Unfolding keeps the response box where it was on the screen, so the earlier
 * messages open upwards, above what you were reading; when the whole card fits, it scrolls into view. Typing in the
 * box brings you back down to it at any time.
 * @param {string} id
 */
export function toggleEarlier(id) {
  const card = () => /** @type {HTMLElement} */ (cardEl(id))
  if (!cardEl(id)?.querySelector('[data-earlier]')) return
  const top = $('.masthead').getBoundingClientRect().bottom + 12
  const wrap = () => /** @type {HTMLElement} */ (card().querySelector('.response-wrap'))
  const open = !state.unfolded.has(id)
  if (!open) {
    const above = top - card().getBoundingClientRect().top // how much of the conversation is above the screen
    if (above > 2) return window.scrollBy({ top: -Math.min(above, innerHeight - top - 120), behavior: 'smooth' })
  }
  const was = wrap().getBoundingClientRect().top
  open ? state.unfolded.add(id) : state.unfolded.delete(id)
  render()
  window.scrollBy(0, wrap().getBoundingClientRect().top - was)
  if (!open) return wrap().scrollIntoView({ block: 'nearest' }) // e.g. you had read up past where the box sat
  const r = card().getBoundingClientRect()
  if (r.top < top && r.height <= innerHeight - top - 12) window.scrollBy(0, r.top - top)
  if (!still()) card().querySelector('.unfolded')?.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 220, easing: 'ease-out' })
}

// ------------------------------------------------------------------ sending back

/** @param {string} id an empty response: shake the box and put the cursor in it */
function nudge(id) {
  const box = responseBox(id)
  if (!box) return
  box.focus()
  replay(box, 'nudge')
}

/** @param {string} id ↵ on a card: its response (and images) go back to whoever asked, or it is deferred */
export async function sendBack(id) {
  if (!id || state.sending.has(id)) return
  if (await deferInstead(id)) return
  const response = (state.drafts[id] || '').trim()
  const images = (state.attached[id] || []).map((img) => img.id)
  if (!response && !images.length) return nudge(id)
  state.sending.add(id)
  await leave(id) // let the card slide out first
  try {
    await api(`/api/items/${id}/send-back`, { json: { response, images } })
    delete state.drafts[id]
    delete state.attached[id]
    toast('Sent back')
  } catch (e) {
    toast(/** @type {Error} */ (e).message, true)
  } finally {
    state.sending.delete(id)
    await refresh() // the next card in the same stack becomes the front one and keeps the selection
  }
}

// ------------------------------------------------------------------ page events

// Clicks: each control by its data attribute; a click anywhere on a card selects it.
document.addEventListener('click', (ev) => {
  const target = targetOf(ev)
  if (!target) return
  const control = /** @type {HTMLElement | null} */ (target.closest('[data-unattach], [data-earlier], [data-say-open], [data-send-back]'))
  const data = control?.dataset ?? {}
  if (data.sendBack) return sendBack(data.sendBack)
  if (control && data.unattach !== undefined) unattach(control)
  if (data.earlier && reachable(data.earlier)) toggleEarlier(data.earlier)
  if (data.sayOpen) toggleSay(data.sayOpen)
  const card = /** @type {HTMLElement | null} */ (target.closest('[data-card]'))?.dataset.card
  if (card && reachable(card)) selectCard(card)
  // a tick later: the browser clears an old selection only after the click, and keeps one just made by dragging
  setTimeout(markCurrent)
})

document.addEventListener('focusin', (ev) => {
  const card = /** @type {HTMLElement | null | undefined} */ (targetOf(ev)?.closest('[data-card]'))?.dataset.card
  if (card && reachable(card)) selectCard(card)
  markCurrent()
})
document.addEventListener('focusout', () => setTimeout(markCurrent))

document.addEventListener('input', (ev) => {
  const box = /** @type {HTMLTextAreaElement | HTMLInputElement | null} */ (targetOf(ev))
  if (box?.dataset?.say) { state.sayDrafts[box.dataset.say] = box.value; return }
  const id = box?.dataset?.response
  if (!box || !id) return
  state.drafts[id] = box.value
  grow(/** @type {HTMLTextAreaElement} */ (box))
  scheduleRead(id) // first: while the daemon reads, a command that read stays shown
  paintDefer(id) // the completion, at once
  const btn = sendButton(id)
  if (btn && !state.sending.has(id)) btn.disabled = !ready(id)
})

// ------------------------------------------------------------------ live updates

/** @param {boolean} live the header says whether the page is connected, or that it keeps trying */
function connection(live) {
  const el = $('#live')
  el.classList.toggle('off', !live)
  el.title = live ? 'Live updates' : 'Plate is not reachable; reconnecting. If it stays like this, run `plate start`.'
  const text = el.querySelector('.live-text')
  if (text) text.textContent = live ? 'live' : 'offline, reconnecting…'
}

/** @type {EventSource | undefined} */
let source
/** The id of the last event the stream delivered: the plate's `last_event_id` passes it when a stream died. */
let lastHeard = 0

function connect() {
  source?.close()
  lastHeard = state.plate?.last_event_id ?? 0
  const src = new EventSource('/api/stream?page') // `page`: the daemon counts the person as present
  source = src
  src.onopen = () => { connection(true); refresh() }
  src.onerror = () => connection(false) // EventSource reconnects on its own
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let pending
  const soon = () => {
    clearTimeout(pending)
    pending = setTimeout(refresh, 100) // one fetch per burst of events
  }
  src.addEventListener('plate', (e) => {
    const env = JSON.parse(/** @type {MessageEvent} */ (e).data)
    lastHeard = Math.max(lastHeard, env.id)
    soon()
  })
  src.addEventListener('presence', soon) // an agent started or stopped listening
}

// After a laptop sleeps, a stream can die without an error; it just goes quiet. The plate's `last_event_id` moves on,
// and the fetch below (every minute, and when the page comes back into view) shows it is past what the stream
// delivered, so take a fresh stream.
const checkStream = async () => {
  await refresh()
  if (state.plate && state.plate.last_event_id > lastHeard) connect()
}
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible') void checkStream()
})
window.addEventListener('online', () => void checkStream())

// ------------------------------------------------------------------ hot reload

/**
 * What a reload keeps (hot.js): everything being written, what is shown and selected, and where you were.
 * @typedef {ReturnType<typeof saveView>} View
 */
function saveView() {
  const active = /** @type {HTMLTextAreaElement | HTMLInputElement | null} */ (document.activeElement)
  const box = active?.dataset?.response || active?.dataset?.say ? active : null
  return {
    drafts: state.drafts, sayDrafts: state.sayDrafts, attached: state.attached, shownIn: state.shownIn,
    selection: state.selection, composing: state.composing, unfolded: [...state.unfolded], scroll: window.scrollY,
    focus: box ? { response: box.dataset.response, say: box.dataset.say, caret: [box.selectionStart ?? 0, box.selectionEnd ?? 0] } : null,
  }
}

/** @param {View} view */
function restoreState(view) {
  Object.assign(state.drafts, view.drafts)
  Object.assign(state.sayDrafts, view.sayDrafts)
  Object.assign(state.attached, view.attached)
  Object.assign(state.shownIn, view.shownIn)
  view.unfolded?.forEach((id) => state.unfolded.add(id))
  state.selection = view.selection ?? null
  state.composing = view.composing ?? null
}

/** @param {View} view after the first render: the scroll and the caret */
function restoreView(view) {
  window.scrollTo(0, view.scroll || 0)
  const f = view.focus
  const box = f && (f.response ? responseBox(f.response) : sayBox(f.say))
  if (f && box) { box.focus(); box.setSelectionRange(f.caret[0], f.caret[1]) }
}

// ------------------------------------------------------------------ start

if (reload.restore) restoreState(reload.restore)
setInterval(checkStream, 60000) // the waits grow without events: the labels and the lock follow each minute
// The masthead is fixed; the page starts below it, however tall it is.
new ResizeObserver(([e]) => document.documentElement.style.setProperty('--masthead-h', `${/** @type {HTMLElement} */ (e.target).offsetHeight}px`))
  .observe($('.masthead'))
setupAlerts()
// The settings first: the words a defer command is made of come with them.
api('/api/config').then((cfg) => {
  if (cfg.defer) useVocabulary(cfg.defer)
  if (cfg.chat_url) { const c = /** @type {HTMLAnchorElement} */ ($('#chat')); c.href = cfg.chat_url; c.hidden = false }
}).catch(() => {}).finally(() => {
  refresh()
  connect()
})
watchUi(saveView)

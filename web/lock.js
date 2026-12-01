// @ts-check
// The lock. Once a card has waited LOCK_MIN minutes while a page was open, the machine awake and its display on
// (`attended_secs`, from the daemon: a night asleep doesn't count), it takes over: it is the only card in reach,
// everything else blurs, moving and messaging do nothing and new cards arrive silently, until it is sent back (or
// cancelled). Then the next overdue card, the longest attended first, takes over at once. It never takes the page
// while you are busy: while you type, or for up to a minute while a response to another card or a message is half
// written; a toast says it is coming. It can't be switched off: an hour of a card in front of you is the limit.

import { pick } from './app.js'
import { $, bump, cardEl, toast } from './dom.js'
import { openIds, state } from './state.js'

const LOCK_MIN = 60
const IDLE_MS = 4000 // a pause this long means you are not in the middle of something
const DRAFT_MAX_MS = 60000 // a half-written draft holds the lock off this long, at most

/** @type {string | null} the overdue card the toast was shown for */
let warned = null
let lastInput = 0
for (const ev of ['keydown', 'input', 'pointerdown']) document.addEventListener(ev, () => { lastInput = Date.now() }, true)

/** The card that has waited longest past the limit, if any. */
function overdue() {
  const cards = (state.plate?.projects ?? []).flatMap((w) => w.cards).filter((c) => c.attended_secs >= LOCK_MIN * 60)
  return cards.sort((a, b) => b.attended_secs - a.attended_secs)[0] ?? null // the loudest first
}

/** @param {string} id whether the person is in the middle of something other than card `id` */
function busy(id) {
  const quiet = Date.now() - lastInput
  if (quiet < IDLE_MS) return true
  const box = /** @type {HTMLTextAreaElement | null} */ (document.activeElement)
  const drafting = state.composing || (box?.dataset?.response && box.dataset.response !== id && box.value.trim())
  return Boolean(drafting) && quiet < DRAFT_MAX_MS
}

/** Lock onto an overdue card, or let go of one that closed; the page checks every two seconds and after each fetch. */
export function updateLock() {
  if (!state.plate) return
  let chain = false
  if (state.locked && !openIds(state.plate).has(state.locked)) { state.locked = null; chain = true } // sent back or cancelled: the next one, at once
  if (!state.locked) {
    const due = overdue()
    if (due && (chain || !busy(due.id))) engage(due.id)
    else if (due && warned !== due.id) {
      warned = due.id
      toast('A card has waited an hour: it takes over when you pause')
    }
  }
  paintLock()
}

/** @param {string} id */
function engage(id) {
  state.locked = id
  state.composing = null
  pick(id)
}

/** The header says it only while it holds the plate: it explains why the keys do nothing. */
function paintLock() {
  document.body.classList.toggle('locked', Boolean(state.locked))
  $('#summary').innerHTML = state.locked ? '<b>locked</b> on one card until you send it back' : ''
}

/** A key that does nothing while locked: the card shakes a little. */
export const lockBump = () => bump(cardEl(state.locked), 'r')

/** @param {string} id whether card `id` may be selected now: anything while unlocked, else only the locked card */
export const reachable = (id) => !state.locked || id === state.locked

setInterval(updateLock, 2000)
paintLock()

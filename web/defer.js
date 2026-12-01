// @ts-check
// A response that ends with "remind me fri 14:00", "defer 2h" and the like defers the card instead of sending it
// back: it leaves the plate and the daemon brings it back then (see when.rs), with what came before as a note to
// whoever asked. The daemon reads the draft as you type; the command lights up in the box, with an alarm clock in
// its corner, and the button says when the card comes back, so ↵ never does something you didn't see.
//
// Before the daemon reads a time, the command being typed is found here, in the page, at once, in one of two states:
// - suggesting: what you typed starts a whole command, from its whole first word on ("remind", "remind me", "defer"):
//   it glimmers, the default that would finish it ("…ind me in 30 min") unfolds faintly after the caret with a tab
//   key on its corner, and Tab types it in;
// - typing: you are writing the time yourself ("remind me in 5", "… 5 mi"): it only glimmers, with nothing to
//   suggest, until it reads as a time (then the alarm clock shows, see mirrorHtml).
// Typing anything else, or moving the caret away from the end, drops it. The words come from the daemon
// (/api/config), so the page and when.rs read the same commands.

import { refresh } from './app.js'
import { api, esc, leave, responseBox, sendButton, still, targetOf, toast } from './dom.js'
import { icon } from './icons.js'
import { state } from './state.js'

/**
 * The daemon's reading of a draft that ends with a command.
 * @typedef {{ note: string, command: string, when: string, deferred_until: string }} Defer
 * @typedef {{ keywords: string[], time_words: string[], completions: string[] }} Vocabulary
 */

/** @param {string} s */
const literal = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')

const words = {
  /** @type {RegExp | null} a command word anywhere in a draft: worth asking the daemon about */
  command: null,
  /** @type {RegExp | null} from a command's start: its keyword, then the time being written */
  time: null,
  /** @type {string[]} the first words of the keywords */
  starts: [],
  /** @type {string[]} */
  timeWords: [],
  /** @type {string[]} */
  completions: [],
}

/**
 * The words of a command, as the daemon reads them. Until they arrive, nothing reads as a command.
 * @param {Vocabulary} v
 */
export function useVocabulary(v) {
  const longestFirst = [...v.keywords].sort((a, b) => b.length - a.length).map(literal)
  words.starts = [...new Set(v.keywords.map((k) => k.split(' ')[0]))]
  words.command = new RegExp(`(^|[^\\p{L}\\p{N}])(${words.starts.map(literal).join('|')})\\s`, 'iu')
  words.time = new RegExp(`^(?:${longestFirst.join('|')})\\s+(.+)$`)
  words.timeWords = v.time_words
  words.completions = v.completions
}

/** @param {string} text */
const mentionsCommand = (text) => words.command?.test(text) ?? false

/** @param {string} word a word being typed could be part of a time */
const timeLike = (word) => /^\d/.test(word) || words.timeWords.some((w) => w.startsWith(word))

const reading = {
  /** @type {Record<string, { text: string, defer: Defer | null }>} card id -> the daemon's reading of that draft */
  of: {},
  /** @type {Set<string>} cards whose draft the daemon is reading now */
  pending: new Set(),
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  timer: undefined,
}

const paint = {
  /** @type {Record<string, boolean>} card id -> whether its draft showed a suggestion last time: it unfolds only when it appears */
  ghosted: {},
  /** @type {Record<string, '' | 'typing' | 'finished'>} */
  highlighted: {},
}

/** @param {string} id the daemon's reading of the card's current draft, when it is a command */
const deferOf = (id) => (!state.attached[id]?.length && reading.of[id]?.text === (state.drafts[id] || '') ? reading.of[id].defer : null)

/**
 * What the page shows: the daemon's reading of the draft, or while it reads a change to a command that read (min
 * -> mins), still the last one, so a command that stays valid never flickers. ↵ always waits for the fresh one.
 * @param {string} id
 * @returns {Defer | null}
 */
function shownDefer(id) {
  const d = deferOf(id)
  const last = reading.of[id]?.defer
  if (d || !reading.pending.has(id) || !last) return d
  const t = typedCommand(id)
  return t ? { ...last, command: (state.drafts[id] || '').slice(t.start) } : null
}

/** @param {string} id */
async function readDefer(id) {
  const text = state.drafts[id] || ''
  /** @type {Defer | null} */
  let defer = null
  if (mentionsCommand(text)) {
    try { defer = (await api('/api/defer-command', { json: { text } })).defer } catch { /* read as a response */ }
  }
  if ((state.drafts[id] || '') !== text) return // typed on meanwhile: a newer reading follows
  reading.of[id] = { text, defer }
  reading.pending.delete(id)
  paintDefer(id)
}

/** @param {string} id the draft changed: the daemon reads it shortly */
export function scheduleRead(id) {
  clearTimeout(reading.timer)
  reading.pending.add(id)
  if (!mentionsCommand(state.drafts[id] || '')) return readDefer(id) // nothing to ask: clear at once
  reading.timer = setTimeout(() => readDefer(id), 120)
}

/**
 * The command being typed at the end of the card's draft, with the caret after it: where it starts, and what a
 * suggestion would add ('' while you write the time yourself).
 * @param {string} id
 */
function typedCommand(id) {
  const box = responseBox(id)
  const text = state.drafts[id] || ''
  const atEnd = box && document.activeElement === box && box.selectionStart === text.length && box.selectionEnd === text.length
  if (!atEnd || state.attached[id]?.length || !words.time) return null
  for (let i = Math.max(0, text.length - 40); i <= text.length - 5; i++) { // the longest command-like ending
    if (i > 0 && /[\p{L}\p{N}]/u.test(text[i - 1])) continue
    const t = text.slice(i).toLowerCase()
    if (t.includes('\n') || !words.starts.some((w) => t.startsWith(w))) continue // from the whole first word on
    const whole = words.completions.find((c) => c.startsWith(t))
    if (whole) return { start: i, ghost: whole.slice(t.length) }
    const time = t.match(words.time)?.[1].trim().split(/\s+/)
    if (time?.every(timeLike)) return { start: i, ghost: '' }
  }
  return null
}

/** @param {string} id the rest of the suggested command, which Tab types in; '' when there is none */
export const completion = (id) => (shownDefer(id) ? '' : typedCommand(id)?.ghost ?? '')

/**
 * What the mirror behind the response box draws: the draft with its command marked, or nothing.
 * @param {string} id
 * @param {boolean} [fresh] the suggestion just appeared: it unfolds
 */
export function mirrorHtml(id, fresh = false) {
  const text = state.drafts[id] || ''
  const d = shownDefer(id)
  if (d) {
    const at = text.lastIndexOf(d.command)
    return `${esc(text.slice(0, at))}<mark class="defer-mark">${esc(d.command)}</mark><span class="defer-badge">${icon('alarm-clock', 11)}</span>${esc(text.slice(at + d.command.length))}`
  }
  const t = typedCommand(id)
  if (!t) return ''
  const ghost = t.ghost ? `<span class="defer-ghost${fresh ? ' fresh' : ''}">${esc(t.ghost)}</span>` : ''
  return `${esc(text.slice(0, t.start))}<mark class="defer-mark typing"><span class="defer-typed">${esc(text.slice(t.start))}</span>${ghost}</mark>${
    t.ghost ? '<span class="defer-badge"><kbd class="defer-tab">tab</kbd></span>' : ''}`
}

/**
 * "today 14:00", "tomorrow 09:00", "Fri 14:00", "5 Dec 09:00"
 * @param {string} iso
 */
export function backAt(iso) {
  const at = new Date(iso)
  const days = Math.round((new Date(at).setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / 864e5)
  const day = days === 0 ? 'today' : days === 1 ? 'tomorrow' : days < 7
    ? at.toLocaleDateString([], { weekday: 'short' }) : at.toLocaleDateString([], { day: 'numeric', month: 'short' })
  return `${day} ${at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })}`
}

/** @param {string} id what the card's button says */
export function sendLabel(id) {
  const d = shownDefer(id)
  return d ? `Defer to ${backAt(d.deferred_until)}` : 'Send back'
}

// The highlight fades in when a command starts and out when it stops being one; a suggestion widens from left to
// right, the highlight with it. While it is suggesting or typing, the box's text is drawn by the mirror behind it
// (the box's own text turns transparent, its caret stays), so the letters you typed can glimmer.
const UNLIT = [{ backgroundColor: 'transparent', boxShadow: '-3px 0 0 2px transparent, 3px 0 0 2px transparent' }]

/**
 * @param {string} id
 * @param {HTMLTextAreaElement} box
 */
export function paintMirror(id, box) {
  const wrap = /** @type {HTMLElement} */ (box.parentElement)
  const mirror = /** @type {HTMLElement | null} */ (wrap.querySelector('.response-mirror'))
  if (!mirror) return
  const suggesting = !shownDefer(id) && Boolean(typedCommand(id)?.ghost)
  const html = mirrorHtml(id, suggesting && !paint.ghosted[id])
  paint.ghosted[id] = suggesting
  const mode = shownDefer(id) ? 'finished' : html ? 'typing' : ''
  wrap.classList.toggle('cmd-typing', mode === 'typing')
  const old = /** @type {HTMLElement | null} */ (mirror.querySelector('.defer-mark'))
  if (mode) {
    mirror.innerHTML = html
    if (!paint.highlighted[id] && !still()) mirror.querySelector('.defer-mark')?.animate(UNLIT, { duration: 160, easing: 'ease-out' })
    const ghost = mirror.querySelector('.defer-ghost.fresh')
    if (ghost && !still()) ghost.animate([{ width: '0px' }, { width: `${ghost.getBoundingClientRect().width}px` }], { duration: 140, easing: 'ease-out' })
  } else if (paint.highlighted[id] && old && !still()) {
    mirror.querySelectorAll('.defer-ghost, .defer-badge').forEach((e) => e.remove())
    old.dataset.leaving = ''
    old.animate(UNLIT, { duration: 160, easing: 'ease-in', fill: 'forwards' }).finished
      .then(() => { if (!paint.highlighted[id]) mirror.innerHTML = '' }).catch(() => {})
  } else if (!old || !('leaving' in old.dataset)) { // a repaint (the caret moved) leaves a fading highlight be
    mirror.innerHTML = ''
  }
  paint.highlighted[id] = mode
  mirror.scrollTop = box.scrollTop
}

/** @param {string} id the mirror and the button follow the draft */
export function paintDefer(id) {
  const box = responseBox(id)
  if (box) paintMirror(id, box)
  const btn = sendButton(id)
  const label = btn?.querySelector('.send-label')
  const text = sendLabel(id)
  if (!btn || !label || label.textContent === text) return
  // "Send back" <-> "Defer to Fri 14:00": the button grows or shrinks to the new words as they slide in
  const from = btn.getBoundingClientRect().width
  label.textContent = text
  if (still()) return
  const to = btn.getBoundingClientRect().width
  btn.style.clipPath = 'inset(-24px -12px -4px 0)' // the longer words don't spill out sideways; the keycap stays
  btn.animate([{ width: `${from}px` }, { width: `${to}px` }], { duration: 200, easing: 'cubic-bezier(.2, .8, .2, 1)' })
    .finished.catch(() => {}).then(() => { btn.style.clipPath = '' })
  label.animate([{ opacity: 0, transform: 'translateY(7px)' }, { opacity: 1, transform: 'none' }], { duration: 200, easing: 'ease-out' })
}

/**
 * ↵ on a draft that ends with a command defers the card: true when it did. ↵ before the reading came waits for it.
 * @param {string} id
 */
export async function deferInstead(id) {
  const text = state.drafts[id] || ''
  if (mentionsCommand(text) && reading.of[id]?.text !== text) await readDefer(id)
  const d = deferOf(id)
  if (!d) return false
  state.sending.add(id)
  const el = await leave(id)
  try {
    await api(`/api/items/${id}/defer`, { json: { when: d.when, ...(d.note ? { note: d.note } : {}) } })
    delete state.drafts[id]
    delete reading.of[id]
    toast(`Deferred to ${backAt(d.deferred_until)}`)
  } catch (e) {
    el?.classList.remove('leaving')
    toast(/** @type {Error} */ (e).message, true)
  } finally {
    state.sending.delete(id)
    await refresh()
  }
  return true
}

// moving the caret away from the end drops the completion
document.addEventListener('selectionchange', () => {
  const id = /** @type {HTMLElement | null} */ (document.activeElement)?.dataset?.response
  if (id && !state.sending.has(id)) paintDefer(id)
})

// the highlight scrolls with the text of a long response
document.addEventListener('scroll', (ev) => {
  const box = /** @type {HTMLElement | null} */ (targetOf(ev))
  if (!box?.dataset?.response) return
  const mirror = /** @type {HTMLElement | null | undefined} */ (box.parentElement?.querySelector('.response-mirror'))
  if (mirror) mirror.scrollTop = box.scrollTop
}, true)

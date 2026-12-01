// @ts-check
// Small helpers the other modules share: finding elements, escaping text for markup, talking to the daemon and
// the toast.

/**
 * The page element `sel` names. Only for elements index.html always has.
 * @param {string} sel
 * @returns {HTMLElement}
 */
export const $ = (sel) => /** @type {HTMLElement} */ (document.querySelector(sel))

/**
 * Text made safe to put into markup.
 * @param {unknown} s
 */
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ESCAPES[c])
/** @type {Record<string, string>} */
const ESCAPES = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }

const isMac = /Mac|iPhone|iPad/.test(navigator.platform)
/** How the Control key is written on this machine. */
export const CTRL = isMac ? '⌃' : 'Ctrl+'

/**
 * A key cap: shown on the selected card (CSS), hidden from screen readers.
 * @param {string} key
 */
export const cap = (key) => `<kbd class="cap" aria-hidden="true">${key}</kbd>`

/** @param {string | null | undefined} id */
export const cardEl = (id) => (id ? /** @type {HTMLElement | null} */ (document.querySelector(`[data-card="${CSS.escape(id)}"]`)) : null)

/** @param {string | null | undefined} id */
export const responseBox = (id) =>
  (id ? /** @type {HTMLTextAreaElement | null} */ (document.querySelector(`[data-response="${CSS.escape(id)}"]`)) : null)

/** @param {string | null | undefined} id */
export const sayBox = (id) => (id ? /** @type {HTMLInputElement | null} */ (document.querySelector(`[data-say="${CSS.escape(id)}"]`)) : null)

/** @param {string} id */
export const sendButton = (id) => /** @type {HTMLButtonElement | null} */ (document.querySelector(`[data-send-back="${CSS.escape(id)}"]`))

/**
 * The element an event happened on, when it is one (not the document or a text node).
 * @param {Event} ev
 */
export const targetOf = (ev) => (ev.target instanceof Element ? ev.target : null)

/** Whether motion is turned down: animations are skipped. */
export const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches

/**
 * Play a CSS animation class again from its start.
 * @param {Element | null | undefined} el
 * @param {string} cls
 * @param {string[]} [others] classes of the same animation to take off first
 */
export function replay(el, cls, others = [cls]) {
  if (!el) return
  el.classList.remove(...others)
  void (/** @type {HTMLElement} */ (el).offsetWidth) // restart the animation
  el.classList.add(cls)
}

/** A card shakes a little sideways: nothing else to show that way, or the key does nothing now. */
export const bump = (/** @type {Element | null | undefined} */ el, /** @type {'l' | 'r'} */ side) => replay(el, `bump-${side}`, ['bump-l', 'bump-r'])

/**
 * A card slides out before it is sent back or deferred: its button is disabled at once.
 * @param {string} id
 */
export async function leave(id) {
  const el = cardEl(id)
  el?.classList.add('leaving')
  el?.querySelector('[data-send-back]')?.setAttribute('disabled', '')
  await new Promise((r) => setTimeout(r, 180))
  return el
}

/**
 * A request to the daemon: JSON in, JSON out. A failure throws with the daemon's message.
 * @param {string} path
 * @param {{ method?: string, json?: unknown, body?: BodyInit, contentType?: string }} [opts]
 *   `json` is sent as JSON; `body` as it is, with `contentType`.
 * @returns {Promise<any>}
 */
export async function api(path, opts = {}) {
  const body = opts.json !== undefined ? JSON.stringify(opts.json) : opts.body
  const r = await fetch(path, {
    method: opts.method ?? (body === undefined ? 'GET' : 'POST'),
    headers: { 'Content-Type': opts.contentType ?? 'application/json' },
    body,
  })
  const answer = await r.json().catch(() => ({}))
  if (!r.ok) throw new Error(answer.error || r.statusText)
  return answer
}

/** @type {ReturnType<typeof setTimeout> | undefined} */
let toastTimer
/**
 * A short message at the bottom of the page; an error stays longer.
 * @param {string} msg
 */
export function toast(msg, err = false) {
  const t = $('#toast')
  t.textContent = msg
  t.className = 'toast' + (err ? ' err' : '')
  t.hidden = false
  clearTimeout(toastTimer)
  toastTimer = setTimeout(() => { t.hidden = true }, err ? 6000 : 2500)
}

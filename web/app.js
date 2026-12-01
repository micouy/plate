// Plate web UI: plain ES module, no build step. Re-fetches /api/plate whenever /api/stream reports a change.
//
// Keyboard, typing first: the selected card's response box always has the focus, so no plain key is a
// shortcut. Ctrl+j/k move between projects (those without cards too, to message them) and Ctrl+h/l through the selected one's queue, taking the focus
// along (each card keeps its draft). Enter sends back (Shift+Enter is a new line), Ctrl+o opens the link,
// Ctrl+/ shows the keys. Ctrl+m opens the box for a message to the selected project: it goes to every agent
// on that project, and a toast says whether any of them is listening.
//
// The lock: once a card has waited an hour, it takes over the plate until it is sent back (see "the lock").
// Every front card carries its key caps; CSS shows them on the selected card (.current). Moving the
// selection only toggles classes, so the caps animate and nothing changes size.

import { cardsChanged, setupAlerts } from './alerts.js'
import { takeSaved, watchUi } from './hot.js'
import { icon } from './icons.js'
import { markdown } from './markdown.js'

const $ = (sel) => document.querySelector(sel)
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]))
const MAX_SHEETS = 4
const isMac = /Mac|iPhone|iPad/.test(navigator.platform)
const CTRL = isMac ? '⌃' : 'Ctrl+'

let plate = null
let current = null // id of the focused front card
const drafts = {} // card id -> response text being written
const sending = new Set()
const shownIn = {} // project id -> id of the card shown on top of its stack (default: the oldest)
const seen = new Set() // cards rendered before: only new ones play the enter animation
let idle = null // id of the selected project when it has no cards (⌃j/⌃k stop there too); then no card is selected
let composing = null // id of the project whose message box is open
const sayDrafts = {} // project id -> message being written
const attached = {} // card id, or 'say:' + project id -> images pasted into its box [{id, url}]
const cap = (key) => `<kbd class="cap" aria-hidden="true">${key}</kbd>`

async function api(path, opts = {}) {
  const r = await fetch(path, { ...opts, headers: { 'Content-Type': 'application/json', ...(opts.headers || {}) } })
  const body = await r.json().catch(() => ({}))
  if (!r.ok) throw new Error(body.error || r.statusText)
  return body
}

let toastTimer
function toast(msg, err = false) {
  const t = $('#toast')
  t.textContent = msg
  t.className = 'toast' + (err ? ' err' : '')
  t.hidden = false
  clearTimeout(toastTimer)
  toastTimer = setTimeout(() => { t.hidden = true }, err ? 6000 : 2500)
}

// ------------------------------------------------------------------ images

// Pasted (or dropped) images go up at once and wait as thumbnails under the box; sending takes them along.
const imageUrl = (id) => `/api/images/${encodeURIComponent(id)}`
const sayKey = (id) => `say:${id}`

function shotsHtml(key) {
  const list = attached[key] || []
  return list.length ? `<div class="shots">${list.map((img) => `<span class="shot"><img src="${esc(img.url)}" alt="Pasted image">
    <button type="button" class="unshot" data-unattach="${esc(key)}" data-image="${esc(img.id)}" aria-label="Remove image">×</button></span>`).join('')}</div>` : ''
}

// The images of a message in the conversation; each opens full size.
const sentShotsHtml = (ids) => ids?.length
  ? `<div class="shots">${ids.map((id) => `<a class="shot" href="${imageUrl(id)}" target="_blank" rel="noopener"><img src="${imageUrl(id)}" alt="Image"></a>`).join('')}</div>` : ''

async function attach(key, files) {
  for (const file of files) {
    try {
      const r = await fetch('/api/images', { method: 'POST', headers: { 'Content-Type': file.type }, body: file })
      const body = await r.json().catch(() => ({}))
      if (!r.ok) throw new Error(body.error || r.statusText)
      const list = (attached[key] ||= [])
      if (!list.some((img) => img.id === body.image.id)) list.push(body.image)
    } catch (e) {
      toast(`Image not added: ${e.message}`, true)
    }
  }
  render()
}

// The box an image lands in: a card's response box, or a project's message box.
function boxKey(target) {
  const el = target?.closest?.('[data-response], [data-say], .card, .say')
  if (!el) return null
  if (el.dataset.response) return el.dataset.response
  if (el.dataset.say) return sayKey(el.dataset.say)
  if (el.dataset.card) return el.dataset.card
  const say = el.querySelector('[data-say]')
  return say ? sayKey(say.dataset.say) : null
}

const imagesIn = (data) => [...(data?.files || [])].filter((f) => f.type.startsWith('image/'))

document.addEventListener('paste', (ev) => {
  const files = imagesIn(ev.clipboardData)
  const key = boxKey(ev.target)
  if (!files.length || !key) return
  ev.preventDefault() // the image, not its file name or a copy of its markup
  attach(key, files)
})
document.addEventListener('dragover', (ev) => {
  if (boxKey(ev.target) && [...(ev.dataTransfer?.types || [])].includes('Files')) ev.preventDefault()
})
document.addEventListener('drop', (ev) => {
  const files = imagesIn(ev.dataTransfer)
  const key = boxKey(ev.target)
  if (!key) return
  ev.preventDefault()
  if (files.length) attach(key, files)
})
document.addEventListener('click', (ev) => {
  const x = ev.target.closest('[data-unattach]')
  if (!x) return
  const key = x.dataset.unattach
  attached[key] = (attached[key] || []).filter((img) => img.id !== x.dataset.image)
  render()
  ;(key.startsWith('say:') ? document.querySelector(`[data-say="${CSS.escape(key.slice(4))}"]`) : responseBox(key))?.focus()
})

const ready = (id) => !!((drafts[id] || '').trim() || attached[id]?.length)

// ------------------------------------------------------------------ formatting

// How long a card has waited for you: the daemon's `attended_secs`, the time since it came onto the plate (created,
// or back with a reply) while a Plate page was open, the machine awake and its display on. It is the clock the lock counts, so the
// label gets loud as the lock comes near, and a night away doesn't shout. `urgency` rises from 0 to 1 on a log
// scale that reaches 1 at SHOUT_MIN minutes, so the first minutes change it most; from then on the wait shouts.
const SHOUT_MIN = 90
function whenHtml(it) {
  const m = it.attended_secs / 60
  const urgency = Math.min(1, Math.log1p(m) / Math.log1p(SHOUT_MIN))
  const text = m < 1 ? 'just now' : `waiting ${m < 60 ? `${Math.floor(m)}m` : m < 1440 ? `${Math.floor(m / 60)}h ${Math.floor(m % 60)}m` : `${Math.floor(m / 1440)}d`}`
  return `<span class="when mono${m >= SHOUT_MIN ? ' shout' : ''}" style="--urgency:${urgency.toFixed(3)}" title="from ${esc(it.from || '')}">${text}</span>`
}

// ------------------------------------------------------------------ chart

function chart(points) {
  const W = 120, H = 26, P = 2
  const max = Math.max(1, ...points.map((p) => Math.max(p.opened, p.closed)))
  const x = (i) => P + (i * (W - 2 * P)) / (points.length - 1)
  const y = (v) => H - P - (v * (H - 2 * P)) / max
  // steps: a count changes at a moment, so the line goes across, then straight up
  const line = (key) => points.map((p, i) => {
    const at = `${x(i).toFixed(1)},${y(p[key]).toFixed(1)}`
    return i ? `${x(i).toFixed(1)},${y(points[i - 1][key]).toFixed(1)} ${at}` : at
  }).join(' ')
  const last = points[points.length - 1]
  return `<span class="spark" title="${last.opened} cards opened (blue) and ${last.closed} closed so far, over time">
    <svg viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" aria-hidden="true">
      <polyline class="l-closed" points="${line('closed')}"/>
      <polyline class="l-open" points="${line('opened')}"/>
    </svg>
    <span class="mono legend"><span class="k-open">${last.opened}</span> · ${last.closed}</span>
  </span>`
}

// ------------------------------------------------------------------ rendering

const shown = (project) => project.cards.find((c) => c.id === shownIn[project.id]) ?? project.cards[0]
const fronts = () => (plate ? plate.projects.filter((w) => w.cards.length).map(shown) : [])
const projectOf = (id) => plate.projects.find((w) => w.cards.some((c) => c.id === id))

// What the card asks now: the last reply, else the task.
const latestAsk = (it) => [...it.thread].reverse().find((m) => m.kind === 'reply')?.text ?? it.task

// The conversation before the latest message, read as it happened: each earlier message as the card showed
// it (a little dimmer), each response of the person as the box they typed it in. The latest message follows.
// A long one folds to what the latest message needs: the first ask (what it is all about) and the message right
// before the latest (what it answers). "N earlier" (⌃u) unfolds the rest in between, in place.
const unfolded = new Set() // ids of cards whose whole conversation shows
function threadHtml(it) {
  const before = [{ kind: 'ask', text: it.task }, ...it.thread].slice(0, -1)
  if (!before.length) return ''
  const msg = (m) => (m.kind === 'response'
    ? `<div class="said md">${markdown(m.text)}${sentShotsHtml(m.images)}</div>`
    : `<div class="task past md">${markdown(m.text)}</div>`)
  if (before.length <= 2) return before.map(msg).join('')
  const middle = before.slice(1, -1)
  const open = unfolded.has(it.id)
  const toggle = `<button class="earlier has-cap mono" type="button" data-earlier="${esc(it.id)}" aria-expanded="${open}">${
    open ? 'hide earlier' : `${middle.length} earlier`}${cap(`${CTRL}u`)}</button>`
  return `${msg(before[0])}${toggle}${open ? `<div class="unfolded">${middle.map(msg).join('')}</div>` : ''}${msg(before.at(-1))}`
}

// ⌃u on a card: unfold its conversation; again, read further up it a screen at a time; once its start shows,
// fold it again, back at your response box. Unfolding keeps the response box where it was on the screen, so the
// earlier messages open upwards, above what you were reading; when the whole card fits, it scrolls into view.
// Typing in the box brings you back down to it at any time.
function toggleEarlier(id) {
  const card = () => document.querySelector(`[data-card="${CSS.escape(id)}"]`)
  if (!card()?.querySelector('[data-earlier]')) return
  const top = $('.masthead').getBoundingClientRect().bottom + 12
  const wrap = () => card().querySelector('.response-wrap')
  let open = !unfolded.has(id)
  if (!open) {
    const above = top - card().getBoundingClientRect().top // how much of the conversation is above the screen
    if (above > 2) return window.scrollBy({ top: -Math.min(above, innerHeight - top - 120), behavior: 'smooth' })
  }
  const was = wrap().getBoundingClientRect().top
  open ? unfolded.add(id) : unfolded.delete(id)
  render()
  window.scrollBy(0, wrap().getBoundingClientRect().top - was)
  if (!open) return wrap().scrollIntoView({ block: 'nearest' }) // e.g. you had read up past where the box sat
  const r = card().getBoundingClientRect()
  if (r.top < top && r.height <= innerHeight - top - 12) window.scrollBy(0, r.top - top)
  if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
    card().querySelector('.unfolded')?.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 220, easing: 'ease-out' })
  }
}

document.addEventListener('click', (ev) => {
  const btn = ev.target.closest('[data-earlier]')
  if (btn && (!locked || btn.dataset.earlier === locked)) toggleEarlier(btn.dataset.earlier)
})

function cardHtml(it, index, total) {
  const on = it.id === current && !idle
  const link = it.link
    ? `<a class="btn has-cap" href="${esc(it.link.url)}" target="_blank" rel="noopener" data-open>${esc(it.link.label)} ↗${cap(`${CTRL}o`)}</a>` : ''
  const enter = seen.size && !seen.has(it.id) ? ' enter' : ''
  return `<article class="card${on ? ' current' : ''}${enter}" data-card="${esc(it.id)}">
    ${threadHtml(it)}
    ${it.came_back && it.defer_note ? `<p class="back-note">${icon('alarm-clock', 13)}<span>${esc(it.defer_note)}</span></p>` : ''}
    <div class="task md">${markdown(latestAsk(it))}</div>
    <div class="has-cap response-wrap">
      <div class="response-mirror" aria-hidden="true">${mirrorHtml(it.id)}</div>
      <textarea class="response" rows="1" maxlength="2000" data-response="${esc(it.id)}"
        placeholder="Response (paste images too)" aria-label="Response">${esc(drafts[it.id] || '')}</textarea>
    </div>
    ${shotsHtml(it.id)}
    ${total > 1 ? `<span class="queue-key has-cap" aria-hidden="true">${cap(`${CTRL}h ${CTRL}l`)}</span>` : ''}
    <div class="foot">
      ${whenHtml(it)}
      ${link}<button class="btn primary has-cap" data-send-back="${esc(it.id)}"${sending.has(it.id) || !ready(it.id) ? ' disabled' : ''}><span class="send-label">${sendLabel(it.id)}</span>${cap('↵')}</button></div>
  </article>`
}

function stackHtml(project) {
  const n = Math.min(project.cards.length - 1, MAX_SHEETS)
  if (!project.cards.length) return ''
  return `<div class="stack" style="--depth:${n}">
    ${cardHtml(shown(project), project.cards.indexOf(shown(project)), project.cards.length)}
    ${Array.from({ length: n }, (_, d) => `<div class="sheet" style="--d:${d + 1}" aria-hidden="true"></div>`).join('')}
  </div>`
}

// The project's deferred cards, quietly: how many, and when the first comes back.
function deferredHtml(w) {
  const mine = (plate.deferred || []).filter((d) => d.project === w.id)
  if (!mine.length) return ''
  const next = mine.map((d) => d.deferred_until).sort()[0]
  return `<span class="deferred-note mono" title="Deferred: they come back by themselves">${mine.length} deferred · back ${esc(backAt(next))}</span>`
}

// How many of the agents on a project follow its events right now (who, on hover): whether a message or an answer
// reaches someone at once. An idle project shows it only if someone does.
function listeningHtml(w) {
  const n = w.listening.length
  if (!n && !w.cards.length && composing !== w.id) return ''
  const title = n ? `Listening now: ${w.listening.join(', ')}` : 'No agent on this project is listening now'
  return `<span class="listening mono${n ? '' : ' none'}" title="${esc(title)}">${icon('radio', 14)}${n}</span>`
}

// The box for a message to the project, while it is open. Sent messages don't stay on the page.
function sayHtml(w) {
  return composing === w.id
    ? `<div class="say"><div class="response-wrap has-cap"><input class="say-input" data-say="${esc(w.id)}" maxlength="240"
        placeholder="Message the agents on this project (paste images too)" aria-label="Message to the agents on ${esc(w.name)}" value="${esc(sayDrafts[w.id] || '')}">
        <kbd class="cap cap-close" aria-hidden="true">${CTRL}m esc</kbd>${cap('↵')}</div>${shotsHtml(sayKey(w.id))}</div>` : ''
}

function render() {
  if (!plate) return
  // keep the focus while it names any open card; refresh() moves it on when that card closes
  const open = plate.projects.flatMap((w) => w.cards.map((c) => c.id))
  if (locked && open.includes(locked)) { current = locked; idle = null }
  if (!open.includes(current)) current = fronts()[0]?.id ?? null
  // a selected project that got cards (or was removed) selects its card instead
  if (idle && !plate.projects.some((w) => w.id === idle && !w.cards.length)) idle = null
  // The box being typed into (a response or a message) survives the render: the new markup gets the live element
  // back, so the caret, the selection, undo and an unfinished IME composition stay as they were.
  const typing = document.activeElement?.matches?.('[data-response], [data-say]') ? document.activeElement : null

  const list = plate.projects
  const clean = list.length && !plate.open
    ? '<div class="clean"><img src="/plate.svg" alt=""><p>Nothing on your plate.</p></div>'
    : ''
  $('#list').innerHTML = list.length
    ? clean + list.map((w) => `<section class="project${w.cards.length ? '' : ' idle'}${w.id === selectedProject() ? ' current' : ''}${locked && w.cards.some((c) => c.id === locked) ? ' lock-host' : ''}" data-project="${esc(w.id)}">
        <header class="project-head"><h2 class="project-name" title="${esc(w.id)}">${esc(w.name)}</h2>${deferredHtml(w)}${listeningHtml(w)}
          <button class="btn say-btn has-cap" type="button" data-say-open="${esc(w.id)}" aria-expanded="${composing === w.id}"
            title="Message the agents on this project">Message${cap(`${CTRL}m`)}</button>${chart(w.activity)}</header>
        ${sayHtml(w)}
        ${stackHtml(w)}
      </section>`).join('')
    : '<p class="empty">No projects yet. Agents add them with <code>plate project add</code>.</p>'

  if (typing) {
    const key = typing.dataset.response ? `[data-response="${CSS.escape(typing.dataset.response)}"]` : `[data-say="${CSS.escape(typing.dataset.say)}"]`
    const fresh = document.querySelector(key)
    if (fresh) { fresh.replaceWith(typing); typing.focus({ preventScroll: true }) }
    if (typing.dataset.response) paintMirror(typing.dataset.response, typing) // the new markup's mirror knew no caret
  }
  document.querySelectorAll('[data-response]').forEach(grow)
  fronts().forEach((c) => seen.add(c.id))
  markCurrent()
}

// Show which card has the focus, and whether its response box is being typed into, without re-rendering.
function markCurrent() {
  keepTyping()
  document.querySelectorAll('.card').forEach((c) => c.classList.toggle('current', !idle && c.dataset.card === current))
  // the selected project: its Message button shows its key
  const here = selectedProject()
  document.querySelectorAll('.project').forEach((s) => s.classList.toggle('current', s.dataset.project === here))
}

// A card that replaced another of a different height grows or shrinks from the old height to its own.
function resizeFrom(card, from) {
  if (!card || !from || matchMedia('(prefers-reduced-motion: reduce)').matches) return
  const to = card.getBoundingClientRect().height
  if (Math.abs(to - from) < 2) return
  // clip only what spills below the moving bottom edge: the keycaps stick out above and to the right
  card.style.clipPath = 'inset(-24px -32px -3px -32px)'
  card.animate([{ height: `${from}px` }, { height: `${to}px` }], { duration: 260, easing: 'cubic-bezier(.2, .8, .2, 1)' })
    .finished.catch(() => {}).then(() => { card.style.clipPath = '' })
}

// Text is being selected on the page (the mouse is down, or a selection outside the text boxes is left):
// taking the focus back would clear it.
let pointerDown = false
document.addEventListener('pointerdown', () => { pointerDown = true }, true)
document.addEventListener('pointerup', () => { pointerDown = false }, true)
const selecting = () => pointerDown || (getSelection().type === 'Range' && !document.activeElement?.dataset?.response)

// The selected card's response box always has the focus, so typing always lands there. It leaves the focus
// alone only while the help is open, text on the page is being selected, or a link or button of the page has it.
function keepTyping() {
  if (idle) { // a project without cards is selected: nothing to type into until its message box opens
    if (document.activeElement?.dataset?.response) document.activeElement.blur()
    return
  }
  const box = responseBox(current)
  const active = document.activeElement
  if (!box || active === box || helpOpen() || selecting()) return
  if (active && active !== document.body && !active.dataset?.response) return
  box.focus({ preventScroll: true })
  box.setSelectionRange(box.value.length, box.value.length)
}

function grow(box) {
  box.style.height = 'auto'
  box.style.height = box.scrollHeight + 'px'
}

let known = null // ids of the open cards at the last fetch; null before the first one

// While the page is open, projects with cards keep their places (the server orders them longest waiting
// first, and a send back can change that), so what you were looking at does not jump away. New ones go last;
// a reload takes the server's order again.
function steady(next, before) {
  if (!before) return next
  const was = new Map(before.projects.filter((w) => w.cards.length).map((w, i) => [w.id, i]))
  const waiting = next.projects.filter((w) => w.cards.length)
  const rank = (w) => was.get(w.id) ?? was.size + waiting.indexOf(w)
  waiting.sort((a, b) => rank(a) - rank(b))
  return { ...next, projects: [...waiting, ...next.projects.filter((w) => !w.cards.length)] }
}

async function refresh() {
  try {
    const before = plate
    plate = steady(await api('/api/plate'), before)
    const open = plate.projects.some((w) => w.cards.some((c) => c.id === current))
    const moved = before && current && !open
    if (moved) current = successor(current, before, plate)
    render()
    if (moved) center(current)
    if (saved) { restoreView(saved); saved = null }
    const cards = plate.projects.flatMap((w) => w.cards.map((c) => ({ ...c, task: latestAsk(c), project_name: w.name })))
    const arrived = known ? cards.filter((c) => !known.has(c.id)) : []
    known = new Set(cards.map((c) => c.id))
    cardsChanged(plate.open, locked ? [] : arrived, pick) // while locked, new cards arrive silently
    updateLock()
  } catch (e) {
    toast(e.message, true)
  }
}

// ------------------------------------------------------------------ actions

// The selected card sits in the middle of the screen.
const center = (id) => document.querySelector(`[data-card="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'center', behavior: 'smooth' })

// The project the selection is in: the selected card's, or the selected project without cards.
const selectedProject = () => idle ?? (current && plate && projectOf(current)?.id) ?? null

function focusCard(id, scroll = true) {
  idle = null
  current = id
  markCurrent()
  if (scroll) center(id)
}

// h/l: show the previous / next card of the focused project's queue, wrapping around at either end; it slides
// in from that side and grows or shrinks to its own height.
function browse(step) {
  if (composing) closeSay()
  if (idle) return
  const project = current && projectOf(current)
  if (!project) return
  const el = document.querySelector(`[data-card="${CSS.escape(current)}"]`)
  const n = project.cards.length
  if (n < 2) { // nothing else in the queue: a small bump
    el?.classList.remove('bump-l', 'bump-r'); void el?.offsetWidth; el?.classList.add(step > 0 ? 'bump-r' : 'bump-l')
    return
  }
  const i = project.cards.findIndex((c) => c.id === current)
  const next = project.cards[(i + step + n) % n]
  const from = el?.getBoundingClientRect().height
  shownIn[project.id] = current = next.id
  seen.add(next.id)
  render()
  const card = document.querySelector(`[data-card="${CSS.escape(next.id)}"]`)
  card?.classList.add(step > 0 ? 'from-right' : 'from-left')
  resizeFrom(card, from)
  center(next.id)
}

// From a notification: show that card on top of its stack and focus it.
function pick(id) {
  const project = projectOf(id)
  if (!project) return
  shownIn[project.id] = id
  seen.add(id)
  current = id
  render()
  center(id)
}

// j/k: the next / previous project, those without cards included (to message them); with cards, the shown one
// is selected.
function move(step) {
  if (!plate?.projects.length) return
  if (composing) closeSay() // moving on drops the message box (its draft stays)
  const list = plate.projects
  const here = selectedProject()
  const i = list.findIndex((w) => w.id === here)
  const next = list[Math.max(0, Math.min(list.length - 1, (i < 0 ? 0 : i) + step))]
  if (next.cards.length) return focusCard(shown(next).id)
  idle = next.id
  markCurrent()
  document.querySelector(`[data-project="${CSS.escape(next.id)}"]`)?.scrollIntoView({ block: 'center', behavior: 'smooth' })
}

// Where the focus goes when card `id` closed between plate `before` and `after` (sent back here, from the CLI,
// or cancelled by whoever asked): the nearest card of its queue that is still open, the later ones first; else
// the shown card of the nearest project that still waits, the lower ones first.
function successor(id, before, after) {
  const openNow = new Set(after.projects.flatMap((w) => w.cards.map((c) => c.id)))
  const waitingBefore = before.projects.filter((w) => w.cards.length)
  const k = waitingBefore.findIndex((w) => w.cards.some((c) => c.id === id))
  if (k < 0) return null
  const queue = waitingBefore[k].cards
  const i = queue.findIndex((c) => c.id === id)
  for (const c of [...queue.slice(i + 1), ...queue.slice(0, i).reverse()]) {
    if (openNow.has(c.id)) { shownIn[waitingBefore[k].id] = c.id; return c.id }
  }
  for (const w of [...waitingBefore.slice(k + 1), ...waitingBefore.slice(0, k).reverse()]) {
    const still = after.projects.find((x) => x.id === w.id)
    if (still?.cards.length) return shown(still).id
  }
  return null
}

// An empty response: shake the box and put the cursor in it.
function nudge(id) {
  const box = document.querySelector(`[data-response="${CSS.escape(id)}"]`)
  if (!box) return
  box.focus()
  box.classList.remove('nudge')
  void box.offsetWidth // restart the animation
  box.classList.add('nudge')
}

// ------------------------------------------------------------------ deferring

// A response that ends with "remind me fri 14:00", "defer 2h" and the like defers the card instead of sending it
// back: it leaves the plate and the daemon brings it back then (see when.rs), with what came before as a note to
// whoever asked. The daemon reads the draft as you type; the command lights up in the box, with an alarm clock in
// its corner, and the button says when the card comes back, so ↵ never does something you didn't see.
const readings = {} // card id -> {text, defer}: the daemon's reading of that draft
const COMMAND_WORD = /(^|[^\p{L}\p{N}])(defer|remind)\s/iu
let readTimer = null

const deferOf = (id) => (!attached[id]?.length && readings[id]?.text === (drafts[id] || '') ? readings[id].defer : null)
const reading = new Set() // card ids whose draft the daemon is reading now

// What the page shows: the daemon's reading of the draft, or while it reads a change to a command that read (min
// -> mins), still the last one, so a command that stays valid never flickers. ↵ always waits for the fresh one.
function shownDefer(id) {
  const d = deferOf(id)
  if (d || !reading.has(id) || !readings[id]?.defer) return d
  const t = typing(id)
  return t ? { ...readings[id].defer, command: (drafts[id] || '').slice(t.start) } : null
}

async function readDefer(id) {
  const text = drafts[id] || ''
  let defer = null
  if (COMMAND_WORD.test(text)) {
    try { defer = (await api('/api/defer-command', { method: 'POST', body: JSON.stringify({ text }) })).defer } catch { /* read as a response */ }
  }
  if ((drafts[id] || '') !== text) return // typed on meanwhile: a newer reading follows
  readings[id] = { text, defer }
  reading.delete(id)
  paintDefer(id)
}

function scheduleRead(id) {
  clearTimeout(readTimer)
  reading.add(id)
  if (!COMMAND_WORD.test(drafts[id] || '')) return readDefer(id) // nothing to ask: clear at once
  readTimer = setTimeout(() => readDefer(id), 120)
}

// Before the daemon reads a time, the command being typed is found here, in the page, at once, in one of two states:
// - suggesting: what you typed starts a whole command, from its whole first word on ("remind", "remind me", "defer"): it glimmers, the
//   default that would finish it ("…ind me in 30 min") unfolds faintly after the caret with a tab key on its
//   corner, and Tab types it in;
// - typing: you are writing the time yourself ("remind me in 5", "… 5 mi"): it only glimmers, with nothing to
//   suggest, until it reads as a time (then the alarm clock shows, see mirrorHtml).
// Typing anything else, or moving the caret away from the end, drops it.
const COMPLETIONS = ['remind me in 30 min', 'remind me tomorrow', 'remind in 30 min', 'remind tomorrow',
  'defer for 30 min', 'defer until tomorrow']
// words a time is written with; the last one may be half typed
const TIME_WORDS = ['one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'for', 'in', 'until', 'till', 'at', 'on', 'by', 'and', 'a', 'an', 'today', 'tomorrow', 'tmrw', 'noon',
  'am', 'pm', 'm', 'min', 'mins', 'minute', 'minutes', 'h', 'hr', 'hrs', 'hour', 'hours', 'd', 'day', 'days', 'w', 'wk', 'week',
  'weeks', 'monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday', 'sunday', 'january', 'february', 'march',
  'april', 'may', 'june', 'july', 'august', 'september', 'october', 'november', 'december']
const timeLike = (word) => /^\d/.test(word) || TIME_WORDS.some((w) => w.startsWith(word))
const ghosted = {} // card id -> whether its draft showed a suggestion last time: it unfolds only when it appears

function typing(id) {
  const box = responseBox(id)
  const text = drafts[id] || ''
  const atEnd = box && document.activeElement === box && box.selectionStart === text.length && box.selectionEnd === text.length
  if (!atEnd || attached[id]?.length) return null
  for (let i = Math.max(0, text.length - 40); i <= text.length - 5; i++) { // the longest command-like ending
    if (i > 0 && /[\p{L}\p{N}]/u.test(text[i - 1])) continue
    const t = text.slice(i).toLowerCase()
    if (t.includes('\n') || !/^(remind|defer)/.test(t)) continue // from the whole first word on
    const whole = COMPLETIONS.find((c) => c.startsWith(t))
    if (whole) return { start: i, ghost: whole.slice(t.length) }
    const time = t.match(/^(?:remind(?: me)?|defer)\s+(.+)$/)?.[1].trim().split(/\s+/)
    if (time?.every(timeLike)) return { start: i, ghost: '' }
  }
  return null
}

function mirrorHtml(id) {
  const text = drafts[id] || ''
  const d = shownDefer(id)
  if (d) {
    ghosted[id] = false
    const at = text.lastIndexOf(d.command)
    return `${esc(text.slice(0, at))}<mark class="defer-mark">${esc(d.command)}</mark><span class="defer-badge">${icon('alarm-clock', 11)}</span>${esc(text.slice(at + d.command.length))}`
  }
  const t = typing(id)
  const fresh = Boolean(t?.ghost) && !ghosted[id]
  ghosted[id] = Boolean(t?.ghost)
  if (!t) return ''
  const ghost = t.ghost ? `<span class="defer-ghost${fresh ? ' fresh' : ''}">${esc(t.ghost)}</span>` : ''
  return `${esc(text.slice(0, t.start))}<mark class="defer-mark typing"><span class="defer-typed">${esc(text.slice(t.start))}</span>${ghost}</mark>${
    t.ghost ? '<span class="defer-badge"><kbd class="defer-tab">tab</kbd></span>' : ''}`
}

// "today 14:00", "tomorrow 09:00", "Fri 14:00", "5 Dec 09:00"
function backAt(iso) {
  const at = new Date(iso)
  const days = Math.round((new Date(at).setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / 864e5)
  const day = days === 0 ? 'today' : days === 1 ? 'tomorrow' : days < 7
    ? at.toLocaleDateString([], { weekday: 'short' }) : at.toLocaleDateString([], { day: 'numeric', month: 'short' })
  return `${day} ${at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })}`
}

const sendLabel = (id) => (shownDefer(id) ? `Defer to ${backAt(shownDefer(id).deferred_until)}` : 'Send back')

// The highlight fades in when a command starts and out when it stops being one; a suggestion widens from left to
// right, the highlight with it. While it is suggesting or typing, the box's text is drawn by the mirror behind it
// (the box's own text turns transparent, its caret stays), so the letters you typed can glimmer.
const highlighted = {} // card id -> '' | 'typing' | 'finished'
const UNLIT = [{ backgroundColor: 'transparent', boxShadow: '-3px 0 0 2px transparent, 3px 0 0 2px transparent' }]
const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches

function paintMirror(id, box) {
  const wrap = box.parentElement
  const mirror = wrap.querySelector('.response-mirror')
  if (!mirror) return
  const html = mirrorHtml(id)
  const mode = shownDefer(id) ? 'finished' : html ? 'typing' : ''
  wrap.classList.toggle('cmd-typing', mode === 'typing')
  const old = mirror.querySelector('.defer-mark')
  if (mode) {
    mirror.innerHTML = html
    if (!highlighted[id] && !still()) mirror.querySelector('.defer-mark')?.animate(UNLIT, { duration: 160, easing: 'ease-out' })
    const ghost = mirror.querySelector('.defer-ghost.fresh')
    if (ghost && !still()) ghost.animate([{ width: '0px' }, { width: `${ghost.getBoundingClientRect().width}px` }], { duration: 140, easing: 'ease-out' })
  } else if (highlighted[id] && old && !still()) {
    mirror.querySelectorAll('.defer-ghost, .defer-badge').forEach((e) => e.remove())
    old.dataset.leaving = ''
    old.animate(UNLIT, { duration: 160, easing: 'ease-in', fill: 'forwards' }).finished
      .then(() => { if (!highlighted[id]) mirror.innerHTML = '' }).catch(() => {})
  } else if (!old || !('leaving' in old.dataset)) { // a repaint (the caret moved) leaves a fading highlight be
    mirror.innerHTML = ''
  }
  highlighted[id] = mode
  mirror.scrollTop = box.scrollTop
}

function paintDefer(id) {
  const box = responseBox(id)
  if (box) paintMirror(id, box)
  const btn = document.querySelector(`[data-send-back="${CSS.escape(id)}"]`)
  const label = btn?.querySelector('.send-label')
  const text = sendLabel(id)
  if (!label || label.textContent === text) return
  // "Send back" <-> "Defer to Fri 14:00": the button grows or shrinks to the new words as they slide in
  const from = btn.getBoundingClientRect().width
  label.textContent = text
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) return
  const to = btn.getBoundingClientRect().width
  btn.style.clipPath = 'inset(-24px -12px -4px 0)' // the longer words don't spill out sideways; the keycap stays
  btn.animate([{ width: `${from}px` }, { width: `${to}px` }], { duration: 200, easing: 'cubic-bezier(.2, .8, .2, 1)' })
    .finished.catch(() => {}).then(() => { btn.style.clipPath = '' })
  label.animate([{ opacity: 0, transform: 'translateY(7px)' }, { opacity: 1, transform: 'none' }], { duration: 200, easing: 'ease-out' })
}

// moving the caret away from the end drops the completion
document.addEventListener('selectionchange', () => {
  const id = document.activeElement?.dataset?.response
  if (id && !sending.has(id)) paintDefer(id)
})

// the highlight scrolls with the text of a long response
document.addEventListener('scroll', (ev) => {
  const id = ev.target.dataset?.response
  if (id) { const m = ev.target.parentElement.querySelector('.response-mirror'); if (m) m.scrollTop = ev.target.scrollTop }
}, true)

async function deferCard(id, d) {
  sending.add(id)
  const el = document.querySelector(`[data-card="${CSS.escape(id)}"]`)
  el?.classList.add('leaving')
  el?.querySelector('[data-send-back]')?.setAttribute('disabled', '')
  await new Promise((r) => setTimeout(r, 180))
  try {
    await api(`/api/items/${id}/defer`, { method: 'POST', body: JSON.stringify({ when: d.when, ...(d.note ? { note: d.note } : {}) }) })
    delete drafts[id]
    delete readings[id]
    toast(`Deferred to ${backAt(d.deferred_until)}`)
  } catch (e) {
    el?.classList.remove('leaving')
    toast(e.message, true)
  } finally {
    sending.delete(id)
    await refresh()
  }
}

async function sendBack(id) {
  if (!id || sending.has(id)) return
  if (COMMAND_WORD.test(drafts[id] || '') && readings[id]?.text !== drafts[id]) await readDefer(id) // ↵ before the reading came
  const d = deferOf(id)
  if (d) return deferCard(id, d)
  const response = (drafts[id] || '').trim()
  const images = (attached[id] || []).map((img) => img.id)
  if (!response && !images.length) return nudge(id)
  sending.add(id)
  const el = document.querySelector(`[data-card="${CSS.escape(id)}"]`)
  el?.classList.add('leaving')
  el?.querySelector('[data-send-back]')?.setAttribute('disabled', '')
  await new Promise((r) => setTimeout(r, 180)) // let the card slide out first
  try {
    await api(`/api/items/${id}/send-back`, { method: 'POST', body: JSON.stringify({ response, images }) })
    delete drafts[id]
    delete attached[id]
    toast('Sent back')
  } catch (e) {
    toast(e.message, true)
  } finally {
    sending.delete(id)
    await refresh() // the next card in the same stack becomes the front one and keeps the focus slot
  }
}

document.addEventListener('click', (ev) => {
  const btn = ev.target.closest('[data-send-back]')
  if (btn) return sendBack(btn.dataset.sendBack)
  const card = ev.target.closest('[data-card]')
  if (card && (!locked || card.dataset.card === locked)) { current = card.dataset.card; idle = null }
  // a tick later: the browser clears an old selection only after the click, and keeps one just made by dragging
  setTimeout(markCurrent)
})

document.addEventListener('focusin', (ev) => {
  const card = ev.target.closest?.('[data-card]')
  if (card && (!locked || card.dataset.card === locked)) { current = card.dataset.card; idle = null }
  markCurrent()
})
document.addEventListener('focusout', () => setTimeout(markCurrent))

document.addEventListener('input', (ev) => {
  if (ev.target.dataset?.say) { sayDrafts[ev.target.dataset.say] = ev.target.value; return }
  const id = ev.target.dataset?.response
  if (!id) return
  drafts[id] = ev.target.value
  grow(ev.target)
  scheduleRead(id) // first: while the daemon reads, a command that read stays shown
  paintDefer(id) // the completion, at once
  const btn = document.querySelector(`[data-send-back="${CSS.escape(id)}"]`)
  if (btn && !sending.has(id)) btn.disabled = !ready(id)
})

const responseBox = (id) => id && document.querySelector(`[data-response="${CSS.escape(id)}"]`)

document.addEventListener('keydown', (ev) => {
  const box = ev.target.closest?.('[data-response]')
  if (ev.ctrlKey && !ev.metaKey && !ev.altKey) { // moving around, also while typing
    const keys = {
      j: () => move(1), k: () => move(-1), l: () => browse(1), h: () => browse(-1),
      u: () => { if (!idle) toggleEarlier(current) }, // the selected card's earlier conversation
      o: () => { if (!idle) document.querySelector(`[data-card="${CSS.escape(current)}"] [data-open]`)?.click() }, // only a selected card's link
      '/': () => setHelp(!helpOpen()),
      m: () => (composing ? closeSay() : openSay(selectedProject() ?? plate?.projects[0]?.id)), // again: close
    }
    const fn = keys[ev.key.toLowerCase()]
    if (!fn) return
    ev.preventDefault()
    if (locked && !'ou/'.includes(ev.key.toLowerCase())) return lockBump() // locked: the link, the conversation, the help
    fn()
    return
  }
  if (helpOpen()) { if (ev.key === 'Escape') { ev.preventDefault(); setHelp(false) } return }
  const say = ev.target.dataset?.say
  if (say) {
    if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); sendMessage(say) }
    if (ev.key === 'Escape') { ev.preventDefault(); closeSay() }
    return
  }
  if (box) {
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) { ev.preventDefault(); sendBack(box.dataset.response) }
    const done = ev.key === 'Tab' && !ev.shiftKey && !shownDefer(box.dataset.response) && typing(box.dataset.response)?.ghost
    if (done) { ev.preventDefault(); document.execCommand('insertText', false, done) } // insertText: ⌘z takes it back
    return
  }
  if (ev.key.length !== 1 || ev.metaKey || ev.ctrlKey) return
  // a project without cards is selected: typing starts a message to it (the key lands in the new box)
  if (idle) return openSay(idle)
  // the focus was somewhere else (a click on the page): a printable key brings it back, and lands in the box
  responseBox(current)?.focus()
})

// ------------------------------------------------------------------ messages to a project

// The message box unfolds under the project's header, and folds away again.
function unfold(el, open) {
  if (!el || matchMedia('(prefers-reduced-motion: reduce)').matches) return Promise.resolve()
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

const sayBlock = (id) => document.querySelector(`[data-say="${CSS.escape(id)}"]`)?.closest('.say')

function openSay(id) {
  if (!id || locked) return
  composing = id
  render()
  const box = document.querySelector(`[data-say="${CSS.escape(id)}"]`)
  box?.focus()
  box?.setSelectionRange(box.value.length, box.value.length) // a draft goes on where it stopped
  unfold(sayBlock(id), true)
}

async function closeSay() {
  const id = composing
  if (!id) return
  composing = null // live refreshes meanwhile render without it
  const block = sayBlock(id)
  if (block) { document.activeElement?.blur(); await unfold(block, false) }
  render()
  markCurrent()
}

async function sendMessage(id) {
  const text = (sayDrafts[id] || '').trim()
  const images = (attached[sayKey(id)] || []).map((img) => img.id)
  if (!text && !images.length) return closeSay()
  try {
    const r = await api(`/api/projects/${encodeURIComponent(id)}/messages`, { method: 'POST', body: JSON.stringify({ text, images }) })
    delete sayDrafts[id]
    delete attached[sayKey(id)]
    const here = plate.projects.find((w) => w.id === id)?.listening ?? []
    toast(here.length
      ? `Sent to ${here.length} listening agent${here.length === 1 ? '' : 's'}`
      : r.audience.length ? 'Sent. Nobody is listening now: the next agent that follows this project gets it'
        : 'Sent. No agent works on this project yet: the first one that follows it gets it')
    await closeSay()
    await refresh()
  } catch (e) {
    toast(e.message, true)
  }
}

document.addEventListener('click', (ev) => {
  const open = ev.target.closest('[data-say-open]')
  if (open) composing === open.dataset.sayOpen ? closeSay() : openSay(open.dataset.sayOpen)
})

// ------------------------------------------------------------------ the lock

// Once a card has waited LOCK_MIN minutes while a page was open, the machine awake and its display on (`attended_secs`, from the
// daemon: a night asleep doesn't count), it takes over: it is the only card in reach, everything else blurs,
// moving and messaging do nothing and new cards arrive silently, until it is sent back (or cancelled). Then the
// next overdue card, the longest attended first, takes over at once. It never takes the page while you are busy:
// while you type, or for up to a minute while a response to another card or a message is half written; a toast
// says it is coming. It can't be switched off: an hour of a card in front of you is the limit.
const LOCK_MIN = 60
const IDLE_MS = 4000 // a pause this long means you are not in the middle of something
const DRAFT_MAX_MS = 60000 // a half-written draft holds the lock off this long, at most
let locked = null // id of the card holding the plate
let warned = null // the overdue card the toast was shown for
let lastInput = 0
for (const ev of ['keydown', 'input', 'pointerdown']) document.addEventListener(ev, () => { lastInput = Date.now() }, true)

function overdue() {
  const cards = plate.projects.flatMap((w) => w.cards).filter((c) => c.attended_secs >= LOCK_MIN * 60)
  return cards.sort((a, b) => b.attended_secs - a.attended_secs)[0] ?? null // the loudest first
}

function busy(id) {
  const quiet = Date.now() - lastInput
  if (quiet < IDLE_MS) return true
  const box = document.activeElement
  const drafting = composing || (box?.dataset?.response && box.dataset.response !== id && box.value.trim())
  return Boolean(drafting) && quiet < DRAFT_MAX_MS
}

function updateLock() {
  if (!plate) return
  const open = new Set(plate.projects.flatMap((w) => w.cards.map((c) => c.id)))
  let chain = false
  if (locked && !open.has(locked)) { locked = null; chain = true } // sent back or cancelled: the next one, at once
  if (!locked) {
    const due = overdue()
    if (due && (chain || !busy(due.id))) engage(due.id)
    else if (due && warned !== due.id) {
      warned = due.id
      toast('A card has waited an hour: it takes over when you pause')
    }
  }
  paintLock()
}

function engage(id) {
  locked = id
  composing = null
  pick(id)
}

// The header says it only while it holds the plate: it explains why the keys do nothing.
function paintLock() {
  document.body.classList.toggle('locked', Boolean(locked))
  $('#summary').innerHTML = locked ? '<b>locked</b> on one card until you send it back' : ''
}

// a key that does nothing while locked: the card shakes a little
function lockBump() {
  const el = document.querySelector(`[data-card="${CSS.escape(locked)}"]`)
  el?.classList.remove('bump-l', 'bump-r'); void el?.offsetWidth; el?.classList.add('bump-r')
}

setInterval(updateLock, 2000)
setInterval(refresh, 60000) // the waits grow without events: the labels and the lock follow each minute
paintLock()

const helpOpen = () => $('#help').classList.contains('open')
function setHelp(open) {
  $('#help').classList.toggle('open', open)
  $('#help').inert = !open
  if (!open && plate) markCurrent()
}
setHelp(false)
$('#help').addEventListener('click', (ev) => { if (ev.target === $('#help')) setHelp(false) })
$('#keys').addEventListener('click', () => setHelp(true))
document.querySelectorAll('.ctrl').forEach((el) => { el.textContent = CTRL.replace('+', '') })

// ------------------------------------------------------------------ live updates

// The header says whether the page is connected: "live", or that Plate can't be reached and the page keeps trying.
function connection(live) {
  const el = $('#live')
  el.classList.toggle('off', !live)
  el.title = live ? 'Live updates' : 'Plate is not reachable; reconnecting. If it stays like this, run `plate start`.'
  el.querySelector('.live-text').textContent = live ? 'live' : 'offline, reconnecting…'
}

let pending = null
function connect() {
  const src = new EventSource('/api/stream?page') // `page`: the daemon counts the person as present
  src.onopen = () => { connection(true); refresh() }
  src.onerror = () => connection(false) // EventSource reconnects on its own
  const soon = () => {
    clearTimeout(pending)
    pending = setTimeout(refresh, 100) // one fetch per burst of events
  }
  src.addEventListener('plate', soon)
  src.addEventListener('presence', soon) // an agent started or stopped listening
}

api('/api/config').then((cfg) => {
  if (cfg.chat_url) { const c = $('#chat'); c.href = cfg.chat_url; c.hidden = false }
}).catch(() => {})
// The masthead is fixed; the page starts below it, however tall it is.
new ResizeObserver(([e]) => document.documentElement.style.setProperty('--masthead-h', `${e.target.offsetHeight}px`))
  .observe(document.querySelector('.masthead'))

// Hot reload (hot.js): what a reload keeps, and putting it back after the first render.
function saveView() {
  const box = document.activeElement?.dataset?.response ? document.activeElement : null
  return { drafts, current, shownIn, scroll: window.scrollY, focus: box?.dataset.response,
    caret: box ? [box.selectionStart, box.selectionEnd] : null }
}

function restoreView(s) {
  window.scrollTo(0, s.scroll || 0)
  const box = s.focus && document.querySelector(`[data-response="${CSS.escape(s.focus)}"]`)
  if (box) { box.focus(); box.setSelectionRange(...s.caret) }
}

let saved = takeSaved()
if (saved) {
  Object.assign(drafts, saved.drafts)
  Object.assign(shownIn, saved.shownIn)
  current = saved.current
}

setupAlerts()
refresh()
connect()
watchUi(saveView)

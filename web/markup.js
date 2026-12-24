// @ts-check
// The page's markup, drawn from the state: projects, their stacks of cards, and each card's conversation. These
// functions only read; render() (app.js) puts what they return on the page.

import { backAt, mirrorHtml, sendLabel } from './defer.js'
import { CTRL, cap, esc } from './dom.js'
import { sentShotsHtml, shotsHtml } from './images.js'
import { icon } from './icons.js'
import { markdown } from './markdown.js'
import { sayHtml } from './say.js'
import { latestAsk, ready, selectedCard, selectedProject, shown, state } from './state.js'

/** @typedef {import('./state.js').Card} Card @typedef {import('./state.js').Project} Project */

/** The most sheets drawn under a stack's top card (styles.css sizes the stack for them). */
const MAX_SHEETS = 4

// How long a card has waited for you: the daemon's `attended_secs`, the time since it came onto the plate (created,
// or back with a reply) while a Plate page was open, the machine awake and its display on. It is the clock the lock
// counts, so the label gets loud as the lock comes near, and a night away doesn't shout. `urgency` rises from 0 to 1
// on a log scale that reaches 1 at SHOUT_MIN minutes, so the first minutes change it most; from then on the wait shouts.
const SHOUT_MIN = 90

/** @param {Card} it */
function whenHtml(it) {
  const m = it.attended_secs / 60
  const urgency = Math.min(1, Math.log1p(m) / Math.log1p(SHOUT_MIN))
  const text = m < 1 ? 'just now' : `waiting ${m < 60 ? `${Math.floor(m)}m` : m < 1440 ? `${Math.floor(m / 60)}h ${Math.floor(m % 60)}m` : `${Math.floor(m / 1440)}d`}`
  return `<span class="when mono${m >= SHOUT_MIN ? ' shout' : ''}" style="--urgency:${urgency.toFixed(3)}" title="from ${esc(it.from || '')}">${text}</span>`
}

/**
 * A project's cards opened and closed over time, as two step lines.
 * @param {import('./state.js').Point[]} points
 */
function chart(points) {
  const W = 120, H = 26, P = 2
  const max = Math.max(1, ...points.map((p) => Math.max(p.opened, p.closed)))
  /** @param {number} i */
  const x = (i) => P + (i * (W - 2 * P)) / (points.length - 1)
  /** @param {number} v */
  const y = (v) => H - P - (v * (H - 2 * P)) / max
  // steps: a count changes at a moment, so the line goes across, then straight up
  /** @param {'opened' | 'closed'} key */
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

/**
 * The conversation before the latest message, read as it happened: each earlier message as the card showed it (a
 * little dimmer), each response of the person as the box they typed it in. The latest message follows. A long one
 * folds to what the latest message needs: the first ask (what it is all about) and the message right before the
 * latest (what it answers). "N earlier" (⌃u) unfolds the rest in between, in place.
 * @param {Card} it
 */
function threadHtml(it) {
  const before = [{ kind: 'ask', text: it.task, images: undefined }, ...it.thread].slice(0, -1)
  if (!before.length) return ''
  /** @param {{ kind: string, text: string | null, images?: string[] }} m */
  const msg = (m) => (m.kind === 'response'
    ? `<div class="said md">${markdown(m.text)}${sentShotsHtml(m.images)}</div>`
    : `<div class="task past md">${markdown(m.text)}</div>`)
  if (before.length <= 2) return before.map(msg).join('')
  const middle = before.slice(1, -1)
  const open = state.unfolded.has(it.id)
  const toggle = `<button class="earlier has-cap mono" type="button" data-earlier="${esc(it.id)}" aria-expanded="${open}">${
    open ? 'hide earlier' : `${middle.length} earlier`}${cap(`${CTRL}u`)}</button>`
  return `${msg(before[0])}${toggle}${open ? `<div class="unfolded">${middle.map(msg).join('')}</div>` : ''}${msg(before[before.length - 1])}`
}

/**
 * @param {Card} it
 * @param {number} total how many cards its project's queue has
 */
function cardHtml(it, total) {
  const on = it.id === selectedCard()
  const link = it.link
    ? `<a class="btn has-cap" href="${esc(it.link.url)}" target="_blank" rel="noopener" data-open>${esc(it.link.label)} ↗${cap(`${CTRL}o`)}</a>` : ''
  const enter = state.seen.size && !state.seen.has(it.id) ? ' enter' : ''
  return `<article class="card${on ? ' current' : ''}${enter}" data-card="${esc(it.id)}">
    ${threadHtml(it)}
    ${it.came_back && it.defer_note ? `<div class="said back-note" title="The note you left when you deferred it">${icon('alarm-clock', 15)}<span>${esc(it.defer_note)}</span></div>` : ''}
    <div class="task md">${markdown(latestAsk(it))}</div>
    <div class="has-cap response-wrap">
      <div class="response-mirror" aria-hidden="true">${mirrorHtml(it.id)}</div>
      <textarea class="response" rows="1" maxlength="2000" data-response="${esc(it.id)}"
        placeholder="Response (paste images too)" aria-label="Response">${esc(state.drafts[it.id] || '')}</textarea>
    </div>
    ${shotsHtml(it.id)}
    ${total > 1 ? `<span class="queue-key has-cap" aria-hidden="true">${cap(`${CTRL}h ${CTRL}l`)}</span>` : ''}
    <div class="foot">
      ${whenHtml(it)}
      ${link}<button class="btn primary has-cap" data-send-back="${esc(it.id)}"${state.sending.has(it.id) || !ready(it.id) ? ' disabled' : ''}><span class="send-label">${sendLabel(it.id)}</span>${cap('↵')}</button></div>
  </article>`
}

/** @param {Project} project its shown card on top, a sheet under it for each card behind */
function stackHtml(project) {
  if (!project.cards.length) return ''
  const n = Math.min(project.cards.length - 1, MAX_SHEETS)
  return `<div class="stack" style="--depth:${n}; --max-sheets:${MAX_SHEETS}">
    ${cardHtml(shown(project), project.cards.length)}
    ${Array.from({ length: n }, (_, d) => `<div class="sheet" style="--d:${d + 1}" aria-hidden="true"></div>`).join('')}
  </div>`
}

/** @param {Project} w the project's deferred cards, quietly: how many, and when the first comes back */
function deferredHtml(w) {
  const mine = (state.plate?.deferred ?? []).filter((d) => d.project === w.id)
  if (!mine.length) return ''
  const next = mine.map((d) => d.deferred_until).sort()[0]
  return `<span class="deferred-note mono" title="Deferred: they come back by themselves">${mine.length} deferred · back ${esc(backAt(next))}</span>`
}

/** Two letters for an avatar: the initials of a two-word label, else its first two characters. @param {string} label */
function badge(label) {
  const words = label.split(/[\s._-]+/).filter(Boolean)
  return (words.length > 1 ? words[0][0] + words[1][0] : label.slice(0, 2)).toUpperCase()
}

/**
 * The agents on a project (who watches it or one of its cards), as avatars with the name on hover. Who is listening
 * now is green. An idle project shows only those who are listening.
 * @param {Project} w
 */
function agentsHtml(w) {
  const agents = w.agents ?? []
  const listening = new Set(w.listening)
  if (!agents.length || (!w.cards.length && !listening.size && state.composing !== w.id)) return ''
  const title = `Agents on this project: ${agents.map((a) => `${a}${listening.has(a) ? ' (listening)' : ''}`).join(', ')}`
  const avatars = agents.map((a) => {
    const on = listening.has(a)
    return `<span class="agent${on ? ' on' : ''}" title="${esc(a)}${on ? ' — listening now' : ''}">${esc(badge(a))}</span>`
  }).join('')
  return `<span class="agents" title="${esc(title)}">${avatars}</span>`
}

/** @param {Project} w */
function projectHtml(w) {
  const classes = ['project']
  if (!w.cards.length) classes.push('idle')
  if (w.id === selectedProject()) classes.push('current')
  if (state.locked && w.cards.some((c) => c.id === state.locked)) classes.push('lock-host')
  return `<section class="${classes.join(' ')}" data-project="${esc(w.id)}">
    <header class="project-head"><h2 class="project-name" title="${esc(w.id)}">${esc(w.name)}</h2>${deferredHtml(w)}${agentsHtml(w)}
      <button class="btn say-btn has-cap" type="button" data-say-open="${esc(w.id)}" aria-expanded="${state.composing === w.id}"
        title="Message the agents on this project">Message${cap(`${CTRL}m`)}</button>${chart(w.activity)}</header>
    ${sayHtml(w)}
    ${stackHtml(w)}
  </section>`
}

/** @param {import('./state.js').Plate} plate everything on the page under the masthead */
export function plateHtml(plate) {
  if (!plate.projects.length) return '<p class="empty">No projects yet. Agents add them with <code>plate project add</code>.</p>'
  const clean = plate.open ? '' : '<div class="clean"><img src="/plate.svg" alt=""><p>Nothing on your plate.</p></div>'
  return clean + plate.projects.map(projectHtml).join('')
}

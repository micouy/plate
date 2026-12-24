// @ts-check
// What the page knows: the plate as the daemon last sent it, and what the person is doing with it. Every module
// reads and changes this one object; render() (app.js) draws it.

/**
 * @typedef {{ label: string, url: string }} Link
 * @typedef {{ kind: 'ask' | 'response' | 'reply', text: string | null, images?: string[], by: string, at: string }} Message
 * @typedef {{
 *   id: string, task: string, link: Link | null, project: string, from: string | null, thread: Message[],
 *   attended_secs: number, came_back?: boolean, defer_note?: string, deferred_until?: string
 * }} Card
 * @typedef {{ opened: number, closed: number }} Point
 * @typedef {{ id: string, name: string, cards: Card[], listening: string[], activity: Point[] }} Project
 * @typedef {{ id: string, task: string, project: string, deferred_until: string }} Deferred
 * @typedef {{ projects: Project[], open: number, deferred: Deferred[], last_event_id: number }} Plate
 * @typedef {{ id: string, url: string }} Image
 * @typedef {{ card: string } | { project: string } | null} Selection
 *   a card, or a project without cards (to message it), or nothing yet
 */

export const state = {
  /** @type {Plate | null} the plate as the daemon last sent it, projects in the page's order (see steady()) */
  plate: null,
  /** @type {Selection} */
  selection: null,
  /** @type {Record<string, string>} card id -> the response being written */
  drafts: {},
  /** @type {Record<string, string>} project id -> the message being written */
  sayDrafts: {},
  /** @type {Record<string, Image[]>} card id, or sayKey(project id) -> images pasted into that box */
  attached: {},
  /** @type {Set<string>} cards being sent back or deferred */
  sending: new Set(),
  /** @type {Record<string, string>} project id -> the card shown on top of its stack (default: the first) */
  shownIn: {},
  /** @type {Set<string>} cards rendered before: only new ones play the enter animation */
  seen: new Set(),
  /** @type {Set<string>} cards whose whole conversation shows */
  unfolded: new Set(),
  /** @type {string | null} the project whose message box is open */
  composing: null,
  /** @type {string | null} the card holding the plate (lock.js) */
  locked: null,
  /** @type {Set<string> | null} the open cards at the last fetch; null before the first one */
  known: null,
}

/** The id of the selected card, if a card is selected. */
export const selectedCard = () => (state.selection && 'card' in state.selection ? state.selection.card : null)

/** The id of the selected project without cards, if one is selected. */
export const idleProject = () => (state.selection && 'project' in state.selection ? state.selection.project : null)

/** @param {string} id */
export const selectCard = (id) => { state.selection = { card: id } }

/** @param {Project} project the card it shows on top of its stack */
export const shown = (project) => project.cards.find((c) => c.id === state.shownIn[project.id]) ?? project.cards[0]

/** The card on top of each stack. */
export const fronts = () => (state.plate ? state.plate.projects.filter((w) => w.cards.length).map(shown) : [])

/** @param {string} id the project card `id` is in */
export const projectOf = (id) => state.plate?.projects.find((w) => w.cards.some((c) => c.id === id))

/** @param {Plate} plate */
export const openIds = (plate) => new Set(plate.projects.flatMap((w) => w.cards.map((c) => c.id)))

/** The project the selection is in: the selected card's, or the selected project without cards. */
export function selectedProject() {
  const card = selectedCard()
  return idleProject() ?? (card && projectOf(card)?.id) ?? null
}

/**
 * What a card asks now: the last reply, else the task.
 * @param {Card} it
 */
export const latestAsk = (it) => [...it.thread].reverse().find((m) => m.kind === 'reply')?.text ?? it.task

/** @param {string} id the box key of a project's message box, for `attached` */
export const sayKey = (id) => `say:${id}`

/** @param {string} id whether the card's response has anything to send */
export const ready = (id) => !!((state.drafts[id] || '').trim() || state.attached[id]?.length)

/**
 * After a new plate: the selection names something that is still there. The locked card stays selected; a card
 * that closed gives way to the first card on the plate; a selected project that got cards selects its shown card.
 */
export function normalizeSelection() {
  const plate = state.plate
  if (!plate) return
  const open = openIds(plate)
  if (state.locked && open.has(state.locked)) return selectCard(state.locked)
  const idle = idleProject()
  if (idle) {
    const project = plate.projects.find((w) => w.id === idle)
    if (!project) state.selection = null
    else if (project.cards.length) return selectCard(shown(project).id)
    else return
  }
  const card = selectedCard()
  if (!card || !open.has(card)) {
    const first = fronts()[0]
    state.selection = first ? { card: first.id } : null
  }
}

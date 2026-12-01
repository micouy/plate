// @ts-check
// Telling the person that new cards arrived: a chime, a desktop notification, the tab title and a favicon badge.
//
// Sound and notifications are switched in the header and remembered in this browser. Browsers allow sound only
// after the page was interacted with, and notifications only after permission, so both stay silent until then.

import { icon } from './icons.js'

const PREFS_KEY = 'plate.alerts'
const TITLE = 'Plate'

/** @typedef {{ id: string, task: string, project_name: string }} Arrival a card that was not there at the last fetch */

const prefs = load()
/** @type {AudioContext | null} */
let audio = null
let unseen = 0 // cards that arrived while the tab was not being looked at
let open = 0
/** @type {HTMLImageElement | null} */
let baseIcon = null

/** @returns {{ sound: boolean, notify: boolean }} */
function load() {
  try {
    return { sound: true, notify: false, ...JSON.parse(localStorage.getItem(PREFS_KEY) || '{}') }
  } catch {
    return { sound: true, notify: false }
  }
}

function save() {
  try { localStorage.setItem(PREFS_KEY, JSON.stringify(prefs)) } catch { /* private mode: keep it for this visit */ }
}

const looking = () => document.visibilityState === 'visible' && document.hasFocus()

// ------------------------------------------------------------------ sound

function unlockAudio() {
  if (audio) return
  try {
    audio = new AudioContext()
  } catch {
    audio = null
  }
}

// A soft two-note chime, synthesized so there is no file to load.
function chime() {
  if (!prefs.sound || !audio) return
  if (audio.state === 'suspended') audio.resume()
  const t0 = audio.currentTime + 0.01
  for (const [freq, at] of [[880, 0], [1318.5, 0.11]]) {
    if (!audio) return
    const osc = audio.createOscillator()
    const gain = audio.createGain()
    osc.type = 'sine'
    osc.frequency.value = freq
    gain.gain.setValueAtTime(0, t0 + at)
    gain.gain.linearRampToValueAtTime(0.12, t0 + at + 0.015)
    gain.gain.exponentialRampToValueAtTime(0.0001, t0 + at + 0.45)
    osc.connect(gain).connect(audio.destination)
    osc.start(t0 + at)
    osc.stop(t0 + at + 0.5)
  }
}

// ------------------------------------------------------------------ desktop notifications

async function enableNotifications() {
  if (!('Notification' in window)) return false
  if (Notification.permission === 'default') await Notification.requestPermission()
  return Notification.permission === 'granted'
}

/**
 * @param {Arrival[]} cards
 * @param {(id: string) => void} onPick
 */
function notify(cards, onPick) {
  if (!prefs.notify || !('Notification' in window) || Notification.permission !== 'granted' || looking()) return
  const first = cards[0]
  const n = new Notification(cards.length === 1 ? `New card · ${first.project_name}` : `${cards.length} new cards`, {
    body: cards.length === 1 ? first.task : cards.map((c) => `${c.project_name}: ${c.task}`).join('\n'),
    tag: 'plate-new', // replaces the previous one instead of stacking
    icon: '/favicon.svg',
  })
  n.onclick = () => { window.focus(); onPick(first.id); n.close() }
}

// ------------------------------------------------------------------ title and favicon

function paintIcon() {
  const link = /** @type {HTMLLinkElement} */ (document.querySelector('link[rel="icon"]'))
  if (!open) { link.type = 'image/svg+xml'; link.href = '/favicon.svg'; return }
  const draw = () => {
    const c = document.createElement('canvas')
    c.width = c.height = 64
    const g = /** @type {CanvasRenderingContext2D} */ (c.getContext('2d'))
    g.drawImage(/** @type {HTMLImageElement} */ (baseIcon), 0, 0, 64, 64)
    const label = open > 99 ? '99' : String(open)
    g.beginPath()
    g.arc(46, 46, 18, 0, Math.PI * 2)
    g.fillStyle = unseen ? '#e0573e' : '#2b4ea6'
    g.fill()
    g.lineWidth = 4
    g.strokeStyle = '#111'
    g.stroke()
    g.fillStyle = '#fff'
    g.font = `bold ${label.length > 1 ? 20 : 24}px Helvetica, Arial, sans-serif`
    g.textAlign = 'center'
    g.textBaseline = 'middle'
    g.fillText(label, 46, 47)
    link.type = 'image/png'
    link.href = c.toDataURL('image/png')
  }
  if (baseIcon?.complete) draw()
  else { baseIcon = new Image(); baseIcon.onload = draw; baseIcon.src = '/favicon.svg' }
}

function paintTitle() {
  const mark = unseen ? `● ${unseen} new · ` : ''
  document.title = open ? `${mark}(${open}) ${TITLE}` : TITLE
  paintIcon()
}

// ------------------------------------------------------------------ the header switches

function paintSwitches() {
  const s = /** @type {HTMLElement} */ (document.getElementById('sound'))
  const n = /** @type {HTMLElement} */ (document.getElementById('notify'))
  s.innerHTML = icon(prefs.sound ? 'volume-2' : 'volume-x')
  s.title = prefs.sound ? 'Chime when new cards arrive: on' : 'Chime when new cards arrive: off'
  s.setAttribute('aria-pressed', String(prefs.sound))
  s.classList.toggle('on', prefs.sound)
  n.innerHTML = icon(prefs.notify ? 'bell' : 'bell-off')
  n.title = prefs.notify ? 'Notify when new cards arrive and this tab is not in front: on' : 'Notify when new cards arrive and this tab is not in front: off'
  n.setAttribute('aria-pressed', String(prefs.notify))
  n.classList.toggle('on', prefs.notify)
}

// ------------------------------------------------------------------ public

export function setupAlerts() {
  // any interaction unlocks sound for the rest of the visit
  for (const ev of ['pointerdown', 'keydown']) window.addEventListener(ev, unlockAudio, { once: true, capture: true })
  const clear = () => { if (looking() && unseen) { unseen = 0; paintTitle() } }
  document.addEventListener('visibilitychange', clear)
  window.addEventListener('focus', clear)
  document.getElementById('sound')?.addEventListener('click', () => {
    prefs.sound = !prefs.sound
    save()
    paintSwitches()
    unlockAudio()
    if (prefs.sound) chime() // a preview of what it sounds like
  })
  document.getElementById('notify')?.addEventListener('click', async () => {
    prefs.notify = !prefs.notify && (await enableNotifications())
    save()
    paintSwitches()
  })
  if (prefs.notify && 'Notification' in window && Notification.permission !== 'granted') prefs.notify = false
  paintSwitches()
}

/**
 * Called after every fetch with the number of open cards and the cards that were not there before.
 * @param {number} openCount
 * @param {Arrival[]} arrived
 * @param {(id: string) => void} onPick
 */
export function cardsChanged(openCount, arrived, onPick) {
  open = openCount
  if (arrived.length) {
    if (!looking()) unseen += arrived.length
    chime()
    notify(arrived, onPick)
  }
  paintTitle()
}

// @ts-check
// Pasted (or dropped) images go up at once and wait as thumbnails under the box; sending takes them along.

import { render } from './app.js'
import { api, esc, responseBox, sayBox, targetOf, toast } from './dom.js'
import { sayKey, state } from './state.js'

/** @param {string} id */
const imageUrl = (id) => `/api/images/${encodeURIComponent(id)}`

/**
 * The images waiting under a box, each with a button that takes it off.
 * @param {string} key a card id, or sayKey(project id)
 */
export function shotsHtml(key) {
  const list = state.attached[key] || []
  return list.length ? `<div class="shots">${list.map((img) => `<span class="shot"><img src="${esc(img.url)}" alt="Pasted image">
    <button type="button" class="unshot" data-unattach="${esc(key)}" data-image="${esc(img.id)}" aria-label="Remove image">×</button></span>`).join('')}</div>` : ''
}

/**
 * The images of a message in the conversation; each opens full size.
 * @param {string[] | undefined} ids
 */
export const sentShotsHtml = (ids) => (ids?.length
  ? `<div class="shots">${ids.map((id) => `<a class="shot" href="${imageUrl(id)}" target="_blank" rel="noopener"><img src="${imageUrl(id)}" alt="Image"></a>`).join('')}</div>` : '')

/**
 * @param {string} key
 * @param {File[]} files
 */
async function attach(key, files) {
  for (const file of files) {
    try {
      const { image } = await api('/api/images', { body: file, contentType: file.type })
      const list = (state.attached[key] ||= [])
      if (!list.some((img) => img.id === image.id)) list.push(image)
    } catch (e) {
      toast(`Image not added: ${/** @type {Error} */ (e).message}`, true)
    }
  }
  render()
}

/**
 * The × on a waiting image: it is taken off, and the box keeps the focus.
 * @param {HTMLElement} x
 */
export function unattach(x) {
  const key = x.dataset.unattach ?? ''
  state.attached[key] = (state.attached[key] || []).filter((img) => img.id !== x.dataset.image)
  render()
  ;(key.startsWith('say:') ? sayBox(key.slice(4)) : responseBox(key))?.focus()
}

/**
 * The box an image lands in: a card's response box, or a project's message box.
 * @param {Element | null} target
 */
function boxKey(target) {
  const el = /** @type {HTMLElement | null | undefined} */ (target?.closest('[data-response], [data-say], .card, .say'))
  if (!el) return null
  if (el.dataset.response) return el.dataset.response
  if (el.dataset.say) return sayKey(el.dataset.say)
  if (el.dataset.card) return el.dataset.card
  const say = /** @type {HTMLElement | null} */ (el.querySelector('[data-say]'))
  return say?.dataset.say ? sayKey(say.dataset.say) : null
}

/** @param {DataTransfer | null} data */
const imagesIn = (data) => [...(data?.files || [])].filter((f) => f.type.startsWith('image/'))

document.addEventListener('paste', (ev) => {
  const files = imagesIn(ev.clipboardData)
  const key = boxKey(targetOf(ev))
  if (!files.length || !key) return
  ev.preventDefault() // the image, not its file name or a copy of its markup
  attach(key, files)
})
document.addEventListener('dragover', (ev) => {
  if (boxKey(targetOf(ev)) && [...(ev.dataTransfer?.types || [])].includes('Files')) ev.preventDefault()
})
document.addEventListener('drop', (ev) => {
  const files = imagesIn(ev.dataTransfer)
  const key = boxKey(targetOf(ev))
  if (!key) return
  ev.preventDefault()
  if (files.length) attach(key, files)
})

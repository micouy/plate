// @ts-check
// A small Markdown subset for card text: bullet and numbered lists, inline code and code blocks, bold and
// italics. Everything else (headings, links, quotes, HTML) stays plain text. The source is escaped first and
// only these tags are added, so card text can never inject markup.

import { esc } from './dom.js'

const BULLET = /^\s*[-*+]\s+(.*)$/
const NUMBERED = /^\s*(\d+)[.)]\s+(.*)$/

/** @param {string | null | undefined} src */
export function markdown(src) {
  const parts = String(src ?? '').split(/```[^\n]*\n?([\s\S]*?)(?:```|$)/)
  // split() with a group alternates: text, code block, text, code block, …
  return parts.map((part, i) => (i % 2 ? `<pre><code>${esc(part.replace(/\n$/, ''))}</code></pre>` : blocks(part))).join('')
}

/** @param {string} text */
function blocks(text) {
  /** @type {string[]} */
  const out = []
  /** @type {string[]} */
  let para = []
  /** @typedef {{ tag: 'ul' | 'ol', start: number, items: string[] }} List */
  let list = /** @type {List | null} */ (null) // the cast keeps it from reading as always null: flushList empties it
  const flushPara = () => { if (para.length) out.push(`<p>${para.map(inline).join('<br>')}</p>`); para = [] }
  const flushList = () => {
    if (!list) return
    const start = list.tag === 'ol' && list.start !== 1 ? ` start="${list.start}"` : ''
    out.push(`<${list.tag}${start}>${list.items.map((it) => `<li>${inline(it)}</li>`).join('')}</${list.tag}>`)
    list = null
  }
  for (const line of text.split('\n')) {
    const b = line.match(BULLET)
    const n = !b && line.match(NUMBERED)
    const tag = b ? 'ul' : n ? 'ol' : null
    if (tag) {
      flushPara()
      if (list?.tag !== tag) { flushList(); list = { tag, start: n ? Number(n[1]) : 1, items: [] } }
      /** @type {List} */ (list).items.push(b ? b[1] : n ? n[2] : '')
    } else if (line.trim()) {
      flushList()
      para.push(line.trim())
    } else {
      flushList()
      flushPara()
    }
  }
  flushList()
  flushPara()
  return out.join('')
}

// Inline code is set aside first, so nothing inside it is formatted (but bold can wrap it); then bold, italics.
/** @param {string} text */
function inline(text) {
  /** @type {string[]} */
  const codes = []
  const held = esc(text).replace(/`([^`]+)`/g, (_, c) => `\u0000${codes.push(c) - 1}\u0000`)
  return emphasis(held).replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[Number(i)]}</code>`)
}

/** @param {string} s */
function emphasis(s) {
  return s
    .replace(/\*\*(?=\S)(.+?)(?<=\S)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^\w])__(?=\S)(.+?)(?<=\S)__(?![\w])/g, '$1<strong>$2</strong>')
    .replace(/(^|[^*\w])\*(?=\S)(.+?)(?<=\S)\*(?![*\w])/g, '$1<em>$2</em>')
    .replace(/(^|[^\w])_(?=\S)(.+?)(?<=\S)_(?![\w])/g, '$1<em>$2</em>')
}

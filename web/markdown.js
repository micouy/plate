// A small Markdown subset for card text: bullet and numbered lists, inline code and code blocks, bold and
// italics. Everything else (headings, links, quotes, HTML) stays plain text. The source is escaped first and
// only these tags are added, so card text can never inject markup.

const esc = (s) => s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]))

const BULLET = /^\s*[-*+]\s+(.*)$/
const NUMBERED = /^\s*(\d+)[.)]\s+(.*)$/

export function markdown(src) {
  const parts = String(src ?? '').split(/```[^\n]*\n?([\s\S]*?)(?:```|$)/)
  // split() with a group alternates: text, code block, text, code block, …
  return parts.map((part, i) => (i % 2 ? `<pre><code>${esc(part.replace(/\n$/, ''))}</code></pre>` : blocks(part))).join('')
}

function blocks(text) {
  const out = []
  let para = []
  let list = null // { tag, start, items }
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
      list.items.push(b ? b[1] : n[2])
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
function inline(text) {
  const codes = []
  const held = esc(text).replace(/`([^`]+)`/g, (_, c) => `\u0000${codes.push(c) - 1}\u0000`)
  return emphasis(held).replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[i]}</code>`)
}

function emphasis(s) {
  return s
    .replace(/\*\*(?=\S)(.+?)(?<=\S)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^\w])__(?=\S)(.+?)(?<=\S)__(?![\w])/g, '$1<strong>$2</strong>')
    .replace(/(^|[^*\w])\*(?=\S)(.+?)(?<=\S)\*(?![*\w])/g, '$1<em>$2</em>')
    .replace(/(^|[^\w])_(?=\S)(.+?)(?<=\S)_(?![\w])/g, '$1<em>$2</em>')
}

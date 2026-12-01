// @ts-check
// Hot reload without a build step: the daemon answers GET /api/ui?since=HASH as soon as a web file changes.
// A stylesheet change is swapped in place; any other change reloads the page, which first saves its state
// (drafts, focus, caret, scroll) for the new page to pick up, so the reload looks like a hot swap.

const KEY = 'plate.hot'

// The state the previous page saved just before it reloaded, once; null after a normal load.
export function takeSaved() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(KEY) || 'null')
    sessionStorage.removeItem(KEY)
    return saved
  } catch {
    return null
  }
}

/** @param {() => unknown} save what the page keeps across a reload */
export async function watchUi(save) {
  /** @type {Record<string, string> | null} */
  let files = null
  let since = ''
  for (;;) {
    try {
      const r = await fetch(`/api/ui?since=${since}`)
      /** @type {{ ui: string, files: Record<string, string> }} */
      const next = await r.json()
      const was = files
      if (was) {
        const changed = Object.keys(next.files).filter((name) => next.files[name] !== was[name])
        if (changed.some((name) => !name.endsWith('.css'))) {
          try { sessionStorage.setItem(KEY, JSON.stringify(save())) } catch { /* reload without it */ }
          location.reload()
          return
        }
        for (const name of changed) swapStylesheet(name, next.files[name])
      }
      files = next.files
      since = next.ui
    } catch {
      await new Promise((r) => setTimeout(r, 1000)) // the daemon is restarting: try again
    }
  }
}

/**
 * @param {string} name
 * @param {string} hash
 */
function swapStylesheet(name, hash) {
  const link = [.../** @type {NodeListOf<HTMLLinkElement>} */ (document.querySelectorAll('link[rel="stylesheet"]'))]
    .find((l) => new URL(l.href).pathname === `/${name}`)
  if (!link) return
  const fresh = /** @type {HTMLLinkElement} */ (link.cloneNode())
  fresh.href = `/${name}?v=${hash}`
  fresh.onload = () => link.remove() // swap once loaded, so nothing flashes unstyled
  link.after(fresh)
}

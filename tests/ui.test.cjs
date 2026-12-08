/**
 * Runs the real UI in a simulated DOM with a fake Tauri backend, so the
 * behaviour that matters is checked without a browser:
 *   1. browser mode reports honestly instead of faking protection
 *   2. clicking the toggle in browser mode surfaces an error, no fake ON state
 *   3. in Tauri mode the backend's answer drives the UI (including refusal)
 *   4. hotkey/tray events arriving from Rust update the UI
 *
 * Needs jsdom (dev dependency). No browser or Rust toolchain required.
 */
const fs = require('fs')
const path = require('path')
const { JSDOM } = require('jsdom')

// Run from the repo root: `npm test` builds first, then runs this.
const ROOT = path.resolve(__dirname, '..')
const js = fs.readFileSync(path.join(ROOT, 'dist/assets/' + fs.readdirSync(path.join(ROOT, 'dist/assets')).find((f) => f.endsWith('.js'))), 'utf8')
const css = fs.readFileSync(path.join(ROOT, 'src/style.css'), 'utf8')

let failures = 0
const check = (name, cond) => {
  console.log(`${cond ? 'PASS' : 'FAIL'}  ${name}`)
  if (!cond) failures++
}

/** Boot the bundle with a stubbed Tauri IPC layer. */
async function boot({ tauri, invokeImpl }) {
  const dom = new JSDOM(
    `<!doctype html><html><body><div id="app"></div></body></html>`,
    { runScripts: 'outside-only', pretendToBeVisual: true, url: 'http://localhost/' }
  )
  const { window } = dom
  const events = {}
  const calls = []

  if (tauri) window.isTauri = true // @tauri-apps/api/core checks exactly this

  window.__TAURI_INTERNALS__ = tauri
    ? {
        invoke: async (cmd, args) => {
          calls.push({ cmd, args })
          if (cmd === 'plugin:event|listen') return 1
          if (cmd === 'plugin:event|unlisten') return null
          return invokeImpl(cmd, args)
        },
        transformCallback: (cb) => {
          const id = Math.floor(Math.random() * 1e6)
          window['_' + id] = cb
          return id
        },
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        convertFileSrc: (p) => p,
        plugins: {},
        runCallback: () => {}
      }
    : undefined

  // No isTauri marker => the module must report browser mode.
  window.document.head.insertAdjacentHTML('beforeend', `<style>${css}</style>`)
  window.eval(js)
  await new Promise((r) => setTimeout(r, 150))
  // Emulates Rust's app.emit(): look up the listener callback registered through
  // the event plugin and call it with the payload.
  const emit = (eventName, payload) => {
    const handlers = Object.keys(window)
      .filter((k) => k.startsWith('_'))
      .map((k) => window[k])
      .filter((fn) => typeof fn === 'function')
    for (const fn of handlers) fn({ event: eventName, id: 1, payload })
  }
  return { window, calls, emit }
}

;(async () => {
  // ---------- 1. browser mode ----------
  {
    const { window } = await boot({ tauri: false })
    const support = window.document.getElementById('support').textContent
    const pressed = window.document.getElementById('toggle').getAttribute('aria-pressed')
    check('browser mode: says a tab is always recorded', /Browser tab/i.test(support))
    check('browser mode: toggle starts OFF', pressed === 'false')

    window.document.getElementById('toggle').click()
    await new Promise((r) => setTimeout(r, 120))
    const after = window.document.getElementById('support').textContent
    check('browser mode: click reveals the truth, no fake protection', /needs the desktop app/i.test(after))
    check(
      'browser mode: toggle stays OFF after failed click',
      window.document.getElementById('toggle').getAttribute('aria-pressed') === 'false'
    )
  }

  // ---------- 2. Tauri mode, backend grants protection ----------
  {
    const { window, calls, emit } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status')
          return { enabled: true, error: null, support: 'Windows: the compositor drops this window from captures.' }
        if (cmd === 'set_capture_protection') return false // OS turns it off
        return null
      }
    })
    check(
      'tauri mode: initial state comes from protection_status',
      window.document.getElementById('toggle').getAttribute('aria-pressed') === 'true'
    )
    check(
      'tauri mode: platform verdict is displayed',
      /compositor/i.test(window.document.getElementById('support').textContent)
    )

    window.document.getElementById('toggle').click()
    await new Promise((r) => setTimeout(r, 150))
    check(
      'tauri mode: UI adopts the state the backend returns (false)',
      window.document.getElementById('toggle').getAttribute('aria-pressed') === 'false'
    )
    const call = calls.find((c) => c.cmd === 'set_capture_protection')
    check('tauri mode: invokes set_capture_protection with enabled:false', call?.args?.enabled === false)

    // A hotkey/tray toggle happening in Rust must move the UI too.
    emit('ghost://protection', {
      enabled: true,
      error: null,
      support: 'Windows: compositor exclusion active.'
    })
    await new Promise((r) => setTimeout(r, 120))
    check(
      'tauri mode: event from Rust flips the UI on',
      window.document.getElementById('toggle').getAttribute('aria-pressed') === 'true'
    )
    check(
      'tauri mode: event payload updates the support line',
      /compositor exclusion active/i.test(window.document.getElementById('support').textContent)
    )

    // An error payload must not be swallowed.
    emit('ghost://protection', {
      enabled: false,
      error: 'the OS refused the call',
      support: 'Windows: compositor exclusion active.'
    })
    await new Promise((r) => setTimeout(r, 120))
    check(
      'tauri mode: error event surfaces and clears the ON state',
      window.document.getElementById('support').textContent === 'the OS refused the call' &&
        window.document.getElementById('toggle').getAttribute('aria-pressed') === 'false'
    )
  }

  // ---------- 3. Tauri mode, backend refuses ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: false, error: null, support: 'Linux: nothing exists.' }
        if (cmd === 'set_capture_protection') throw new Error('not supported on this platform')
        return null
      }
    })
    window.document.getElementById('toggle').click()
    await new Promise((r) => setTimeout(r, 150))
    check(
      'refusal: stays OFF so the badge never lies',
      window.document.getElementById('toggle').getAttribute('aria-pressed') === 'false'
    )
    check(
      'refusal: error text is surfaced',
      /not supported/i.test(window.document.getElementById('support').textContent)
    )
    check(
      'refusal: support text is flagged as a warning',
      window.document.getElementById('support').classList.contains('warn')
    )
  }

  console.log(failures === 0 ? '\nALL CHECKS PASSED' : `\n${failures} CHECK(S) FAILED`)
  process.exit(failures === 0 ? 0 : 1)
})().catch((e) => {
  console.error('HARNESS ERROR', e)
  process.exit(1)
})

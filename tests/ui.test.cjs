/**
 * Behaviour tests for the panel, run against the built bundle in a simulated
 * DOM with a fake Tauri backend. No browser, no Rust toolchain, no API key.
 *
 * The properties that matter for this app:
 *   1. a browser preview never claims to have captured or protected anything
 *   2. the answer pipeline renders only what the backend reports, as plain text
 *   3. an error from the backend is shown, and the spinner always clears
 *   4. model output is never injected as HTML
 *   5. the panel has no settings screen, so it cannot show a value that
 *      differs from what a request uses
 */
const fs = require('fs')
const path = require('path')
const { JSDOM } = require('jsdom')

const ROOT = path.resolve(__dirname, '..')
const assets = path.join(ROOT, 'dist/assets')
const jsFile = fs.readdirSync(assets).find((f) => f.endsWith('.js'))
const js = fs.readFileSync(path.join(assets, jsFile), 'utf8')

let failures = 0
const check = (name, cond, detail) => {
  console.log(`${cond ? 'PASS' : 'FAIL'}  ${name}`)
  if (!cond) {
    failures++
    if (detail !== undefined) console.log('       got:', detail)
  }
}

const html = fs.readFileSync(path.join(ROOT, 'dist/index.html'), 'utf8')
const inline = html.replace(/<script[^>]*src="[^"]*"[^>]*><\/script>/, '')

async function boot({ tauri, invokeImpl, access }) {
  const dom = new JSDOM(inline, { runScripts: 'outside-only', pretendToBeVisual: true, url: 'http://localhost/' })
  const { window } = dom
  const calls = []
  // id -> event name, so emitting an event only calls the listeners that
  // actually subscribed to it (a real emitter does not fan out to everything).
  const listeners = new Map()

  if (tauri) window.isTauri = true

  window.__TAURI_INTERNALS__ = {
    invoke: async (cmd, args) => {
      calls.push({ cmd, args })
      if (cmd === 'plugin:event|listen') {
        const id = args?.handler
        if (id !== undefined) listeners.set(id, args?.event)
        return id ?? 1
      }
      if (cmd === 'plugin:event|unlisten') return null
      // Access is a precondition, not the subject, of most of these tests: give
      // them a granted install unless the case is about the gate itself.
      if (cmd === 'access_status' && access === undefined) return ALLOWED
      if (cmd === 'access_status' && access !== undefined) return access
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

  window.eval(js)
  await new Promise((r) => setTimeout(r, 200))

  const emit = (eventName, payload) => {
    for (const [id, name] of listeners) {
      if (name !== eventName) continue
      const fn = window['_' + id]
      if (typeof fn === 'function') fn({ event: eventName, id, payload })
    }
  }

  return { window, calls, emit }
}

const text = (window, id) => window.document.getElementById(id)?.textContent ?? ''

// What the backend returns for a granted install. Mirrors `AccessView`.
const ALLOWED = {
  signed_in: true,
  allowed: true,
  message: '',
  code: '12345678',
  display_name: 'tester',
  used_today: 1200,
  token_limit: 20000,
  remaining_tokens: 18800,
  request_limit: 50,
  remaining_requests: 48,
  is_admin: false
}

;(async () => {
  // ---------- 1. browser preview ----------
  {
    const { window, calls } = await boot({
      tauri: false,
      invokeImpl: async () => null
    })

    check('browser: says it is a browser preview', /browser/i.test(text(window, 'state')),
      text(window, 'state'))

    window.document.getElementById('ask').click()
    await new Promise((r) => setTimeout(r, 100))
    check('browser: Ask never claims a capture happened', !/Capturing|Thinking/.test(text(window, 'state')),
      text(window, 'state'))
    check('browser: no capture command was sent', !calls.some((c) => c.cmd === 'capture_and_ask'))
  }

  // ---------- 2. full answer flow in Tauri mode ----------
  {
    const { window, emit, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'Windows: compositor drops this panel.' }
        if (cmd === 'capture_and_ask') return null
        return null
      }
    })

    window.document.getElementById('question').value = 'what is this error?'
    window.document.getElementById('ask').click()
    // Synchronously after the click: the button and input are already locked.
    check('tauri: shows that it is capturing', /Capturing/i.test(text(window, 'state')), text(window, 'state'))
    check('tauri: Ask button is disabled while working',
      window.document.getElementById('ask').disabled === true)
    await new Promise((r) => setTimeout(r, 80))

    const call = calls.find((c) => c.cmd === 'capture_and_ask')
    check('tauri: the typed question is sent', call?.args?.question === 'what is this error?', JSON.stringify(call?.args))
    check('tauri: the mode defaults to quick', call?.args?.mode === 'quick', JSON.stringify(call?.args))

    emit('panel://assist', {
      stage: 'thinking', text: '', error: '', provider: '', model: '',
      source: 'Display 1', width: 1568, height: 882, bytes: 245000, latencyMs: 0
    })
    await new Promise((r) => setTimeout(r, 60))
    check('tauri: thinking stage is announced',
      /thinking/i.test(text(window, 'state')), text(window, 'state'))

    emit('panel://assist', {
      stage: 'done',
      text: 'TypeError on line 4: items is undefined before the map call.',
      error: '', provider: 'openai', model: 'gpt-4.1-mini',
      source: 'Display 1', width: 1568, height: 882, bytes: 245000, latencyMs: 2100
    })
    await new Promise((r) => setTimeout(r, 60))

    check('tauri: the answer text is shown', /items is undefined/.test(text(window, 'answer')), text(window, 'answer'))
    check('tauri: the answer state is not an error',
      window.document.getElementById('state').dataset.tone !== 'error')
    check('tauri: Ask button is usable again', window.document.getElementById('ask').disabled === false)
    check('tauri: Copy is enabled once there is an answer',
      window.document.getElementById('copy').disabled === false)
    // The panel stays quiet: no provider/model/latency telemetry line.
    check('tauri: no telemetry line is added to the panel',
      window.document.getElementById('meta') === null)
  }

  // ---------- 3. model output must never be HTML ----------
  {
    const { window, emit } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'x' }
      }
    })
    emit('panel://assist', {
      stage: 'done',
      text: '<img src=x onerror="window.__pwned=1"><script>window.__pwned=1</script>',
      error: '', provider: 'openai', model: 'm', source: 's',
      width: 10, height: 10, bytes: 1000, latencyMs: 5
    })
    await new Promise((r) => setTimeout(r, 60))
    check('security: model output is rendered as text, not HTML',
      window.__pwned === undefined &&
        window.document.querySelector('#answer img') === null &&
        window.document.querySelector('#answer script') === null)
    check('security: the raw markup is still visible to the user',
      text(window, 'answer').includes('<img src=x'))
  }

  // ---------- 4. provider errors ----------
  {
    const { window, emit } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: false, error: 'Linux: no exclusion', support: 'Linux.' }
      }
    })

    window.document.getElementById('ask').click()
    await new Promise((r) => setTimeout(r, 60))
    emit('panel://assist', {
      stage: 'error',
      text: '', error: 'Add a OpenAI API key in settings (Settings button, bottom right).',
      provider: '', model: '', source: '', width: 0, height: 0, bytes: 0, latencyMs: 0
    })
    await new Promise((r) => setTimeout(r, 60))

    check('errors: the message is shown in the answer area',
      /API key/i.test(text(window, 'answer')), text(window, 'answer'))
    check('errors: the state is marked as an error',
      window.document.getElementById('state').dataset.tone === 'error')
    check('errors: the spinner always clears', window.document.getElementById('ask').disabled === false)
    check('errors: Copy is disabled with no answer',
      window.document.getElementById('copy').disabled === true)
  }

  // ---------- 5. there is no settings screen ----------
  {
    // The panel is meant to be minimal, and every value it used to edit now
    // lives in .env. This block is what stops a settings form creeping back in.
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        return null
      }
    })
    const doc = window.document
    for (const gone of ['settings-button', 'view-settings', 'api-key', 'provider',
      'model', 'target', 'capture-hotkey', 'ask-hotkey', 'system-prompt',
      'save-settings', 'reload-env', 'clear-key', 'settings-path', 'env-path']) {
      check(`no settings: #${gone} is gone`, doc.getElementById(gone) === null)
    }
    // The gear was the only way in; the shortcut list button must remain.
    check('no settings: the shortcut list is still reachable',
      doc.getElementById('shortcuts-button') !== null)
    // And nothing in the shipped bundle can still be *asking* for those values.
    const bundle = fs.readFileSync(path.join(assets, jsFile), 'utf8')
    for (const cmd of ['get_settings', 'save_settings', 'reload_env']) {
      check(`no settings: the ${cmd} command is not invoked`, !bundle.includes(cmd))
    }
  }

  // ---------- 6. the new hotkey surface ----------
  {
    const { window, emit, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'capture_and_ask' || cmd === 'ask_last_shot') return null
        // Two frames are staged, so Send is a legitimate click here.
        if (cmd === 'staged_count') return { count: 2, max: 3 }
        return null
      }
    })

    const doc = window.document

    // Alt+H: the shortcut overlay, with the keys the user asked for.
    emit('panel://shortcuts', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('shortcuts: Alt+H opens the overlay',
      !doc.getElementById('view-shortcuts').classList.contains('hidden'))
    const keys = doc.getElementById('keys').textContent
    for (const combo of ['Alt + /', 'Ctrl + Shift + S', 'Ctrl + Shift + D', 'Ctrl + Shift + E',
      'Ctrl + Shift + T', 'Ctrl + Shift + R', 'Alt + H', 'Alt + Z', 'Ctrl + Shift + Q']) {
      check(`shortcuts: ${combo} is listed`, keys.includes(combo), keys.slice(0, 120))
    }
    check('shortcuts: every entry has a description',
      doc.querySelectorAll('#keys dd').length === doc.querySelectorAll('#keys dt').length)
    check('shortcuts: the overlay says what Alt+/ does',
      /show \/ hide/i.test(keys), keys.slice(0, 80))

    emit('panel://shortcuts', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('shortcuts: Alt+H again closes it',
      doc.getElementById('view-shortcuts').classList.contains('hidden'))

    // Alt+Z: dim mode.
    emit('panel://dim', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('dim: Alt+Z dims the panel', doc.getElementById('panel').classList.contains('dim'))
    emit('panel://dim', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('dim: Alt+Z again restores it', !doc.getElementById('panel').classList.contains('dim'))

    // Ctrl+Shift+T: typing on/off.
    emit('panel://typing', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('typing: Ctrl+Shift+T pauses the input', doc.getElementById('question').disabled === true)
    check('typing: the pause is announced', /paused/i.test(text(window, 'state')), text(window, 'state'))
    emit('panel://typing', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('typing: Ctrl+Shift+T resumes it', doc.getElementById('question').disabled === false)

    // Ctrl+Shift+R: reset.
    doc.getElementById('question').value = 'half-typed question'
    emit('panel://reset-typing', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('reset: Ctrl+Shift+R clears the input', doc.getElementById('question').value === '')
    check('reset: Ctrl+Shift+R clears the answer', !/half-typed/.test(text(window, 'answer')))

    // Send / Debug send the staged buffer instead of taking a new screenshot.
    doc.getElementById('send').click()
    await new Promise((r) => setTimeout(r, 80))
    const send = calls.find((c) => c.cmd === 'send_staged_shots')
    check('send: sends the staged shots', send?.args?.mode === 'quick', JSON.stringify(send?.args))
    check('send: never takes a second screenshot',
      !calls.some((c) => c.cmd === 'capture_and_ask'))

    doc.getElementById('debug').click()
    await new Promise((r) => setTimeout(r, 80))
    const debug = [...calls].reverse().find((c) => c.cmd === 'send_staged_shots')
    check('debug: asks in debug mode', debug?.args?.mode === 'debug', JSON.stringify(debug?.args))
  }

  // ---------- 7. ask hotkey focuses the question box ----------
  {
    const { window, emit } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        return null
      }
    })

    emit('panel://shortcuts', undefined)
    await new Promise((r) => setTimeout(r, 60))
    emit('panel://focus-question', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('ask hotkey: panel returns to the answer view',
      !window.document.getElementById('view-answer').classList.contains('hidden'))
    check('ask hotkey: the shortcut overlay closes',
      window.document.getElementById('view-shortcuts').classList.contains('hidden'))
    check('ask hotkey: the question box has focus',
      window.document.activeElement?.id === 'question', window.document.activeElement?.id)
  }

  // ---------- 12. the panel is near-white and colourless ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
      }
    })
    const doc = window.document
    const css = Array.from(doc.styleSheets)
      .flatMap((sheet) => {
        try {
          return Array.from(sheet.cssRules).map((rule) => rule.cssText)
        } catch {
          return []
        }
      })
      .join('\n')

    // The palette must contain no saturated accent. A green/blue/teal hex is
    // the specific regression this guards: the old theme used #3ddc97.
    const banned = /#3ddc97|#7cb8ff|#f0a35e|61,\s*220,\s*151|124,\s*184,\s*255/i
    const styleText = fs.readFileSync(
      path.join(ROOT, 'src', 'style.css'),
      'utf8'
    )
    check('theme: no green/blue accent survives in the stylesheet',
      !banned.test(styleText),
      (styleText.match(banned) || [])[0])

    // Everything the user reads is a grey or near-white.
    check('theme: the panel background is near-white',
      /--bg:\s*rgba\(\s*25[0-9]/.test(styleText), 'bg is not near-white')
    check('theme: body text is near-black',
      /--text:\s*#1[0-9a-f]{5}/i.test(styleText), 'text is not near-black')

    // Only failure states may be coloured.
    const colourVars = (styleText.match(/--(warn|danger|on|off|working):/g) || []).sort()
    check('theme: only warn and danger are allowed to be coloured',
      JSON.stringify(colourVars) === JSON.stringify(['--danger:', '--warn:']),
      JSON.stringify(colourVars))

    check('layout: there is no provider/model telemetry readout',
      doc.getElementById('meta') === null)

    // The panel is meant to be ~3x3 in, not a dashboard.
    const cfg = JSON.parse(fs.readFileSync(path.join(ROOT, 'src-tauri', 'tauri.conf.json'), 'utf8'))
    const win = cfg.app.windows[0]
    check('layout: the default window is 320x320',
      win.width === 320 && win.height === 320, `${win.width}x${win.height}`)
    check('layout: the window starts hidden',
      win.visible === false, String(win.visible))
    check('layout: still frameless, on top and excluded from capture',
      win.decorations === false && win.alwaysOnTop === true && win.contentProtected === true)
  }

  // ---------- 13. multiple screenshots ----------
  {
    let staged = 0
    const { window, emit, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'staged_count') return { count: staged, max: 3 }
        if (cmd === 'capture_stage') return null
        if (cmd === 'clear_staged') { const n = staged; staged = 0; return n }
        return null
      }
    })
    const doc = window.document

    // Nothing staged: the row is hidden and Send is unavailable.
    await new Promise((r) => setTimeout(r, 80))
    check('multi: the stage row is hidden when empty',
      doc.getElementById('stage-row').classList.contains('hidden'))
    check('multi: Send is disabled with nothing staged',
      doc.getElementById('send').disabled === true)

    // The + Shot button stages a frame without asking.
    doc.getElementById('add').click()
    await new Promise((r) => setTimeout(r, 80))
    check('multi: + Shot stages a frame', calls.some((c) => c.cmd === 'capture_stage'))
    check('multi: staging does not call the model',
      !calls.some((c) => c.cmd === 'send_staged_shots' || c.cmd === 'capture_and_ask'))

    // The backend reports progress; the row shows n of max.
    staged = 2
    emit('panel://assist', {
      stage: 'staged', text: '', error: '', provider: '', model: '',
      source: '', width: 0, height: 0, bytes: 0, latencyMs: 0, count: 2
    })
    await new Promise((r) => setTimeout(r, 80))
    check('multi: the staged count is shown',
      /2 of 3/.test(text(window, 'stage-count')), text(window, 'stage-count'))
    check('multi: the stage row appears once something is staged',
      !doc.getElementById('stage-row').classList.contains('hidden'))
    check('multi: Send becomes available', doc.getElementById('send').disabled === false)

    // Clearing empties the buffer.
    doc.getElementById('stage-clear').click()
    await new Promise((r) => setTimeout(r, 80))
    check('multi: Clear discards the staged frames', calls.some((c) => c.cmd === 'clear_staged'))
    check('multi: the row hides again',
      doc.getElementById('stage-row').classList.contains('hidden'))
  }

  // ---------- 14. auto-typer ----------
  {
    let armCount = 0
    const { window, emit, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'staged_count') return { count: 0, max: 3 }
        if (cmd === 'arm_typer') { armCount++; return 42 }
        return null
      }
    })
    const doc = window.document

    // An answer arrives, so there is something to type.
    emit('panel://assist', {
      stage: 'done', text: 'const x = 1\nconst y = 2', error: '', provider: 'groq',
      model: 'm', source: 's', width: 10, height: 10, bytes: 100, latencyMs: 5, count: 0
    })
    await new Promise((r) => setTimeout(r, 60))
    check('typer: Type is enabled once there is an answer',
      doc.getElementById('type').disabled === false)

    doc.getElementById('type').click()
    await new Promise((r) => setTimeout(r, 60))
    check('typer: clicking Type arms the typer', armCount === 1)
    check('typer: the armed state is visible on the panel',
      doc.getElementById('panel').classList.contains('armed'))
    check('typer: the state names the character count',
      /42/.test(text(window, 'state')), text(window, 'state'))

    // The Stop button is only available while armed.
    check('typer: Stop appears while armed',
      !doc.getElementById('stop').classList.contains('hidden'))

    // There is no second press to make: the trigger is the user's next
    // keystroke in whatever window they are typing in, which the panel cannot
    // see and must not claim to.
    check('typer: Type does not invite a second click',
      !/Type now/i.test(doc.getElementById('type').textContent),
      doc.getElementById('type').textContent)
    check('typer: the armed label names the real trigger',
      /arm/i.test(doc.getElementById('type').textContent),
      doc.getElementById('type').textContent)

    // Clicking again cancels rather than firing: there is nothing to fire
    // until a key is pressed in the target window.
    doc.getElementById('type').click()
    await new Promise((r) => setTimeout(r, 60))
    check('typer: a second click cancels instead of firing', armCount === 1)
    check('typer: cancelling calls the backend', 
      calls.some((c) => c.cmd === 'cancel_typer'))
    check('typer: the armed marker clears on cancel',
      !doc.getElementById('panel').classList.contains('armed'))
    check('typer: Stop disappears once disarmed',
      doc.getElementById('stop').classList.contains('hidden'))

    // Stop leaves the mode without typing anything.
    doc.getElementById('type').click()
    await new Promise((r) => setTimeout(r, 60))
    check('typer: re-armed before testing Stop',
      doc.getElementById('panel').classList.contains('armed'))
    const before = calls.filter((c) => c.cmd === 'arm_typer').length
    doc.getElementById('stop').click()
    await new Promise((r) => setTimeout(r, 60))
    check('typer: Stop calls the backend cancel',
      calls.some((c) => c.cmd === 'cancel_typer'))
    check('typer: Stop clears the armed marker',
      !doc.getElementById('panel').classList.contains('armed'))
    check('typer: Stop does not itself fire a typing run',
      calls.filter((c) => c.cmd === 'arm_typer').length === before)

    // A failure must not leave the panel looking armed.
    const failing = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'staged_count') return { count: 0, max: 3 }
        if (cmd === 'arm_typer') throw new Error('no answer to type')
        return null
      }
    })
    failing.window.document.getElementById('type').click()
    await new Promise((r) => setTimeout(r, 60))
    check('typer: a failure clears the armed marker',
      !failing.window.document.getElementById('panel').classList.contains('armed'))
    check('typer: the failure is shown',
      /no answer/.test(text(failing.window, 'state')), text(failing.window, 'state'))
  }

  // ---------- 9. the access gate ----------
  {
    // No session: the sign-in card is what opens, and nothing else is usable.
    const { window, calls } = await boot({
      tauri: true,
      access: {
        ...ALLOWED,
        signed_in: false,
        allowed: false,
        message: 'Sign in with the code and password you were given.',
        code: '',
        display_name: '',
        remaining_tokens: 0,
        remaining_requests: 0
      },
      invokeImpl: async () => null
    })

    const login = window.document.getElementById('view-login')
    const answerPane = window.document.getElementById('view-answer')
    check('gate: the sign-in card is shown when there is no session',
      !login.classList.contains('hidden'))
    check('gate: the answer view is not shown at the same time',
      answerPane.classList.contains('hidden'))
    check('gate: the reason is printed',
      /sign in with the code/i.test(text(window, 'login-error')), text(window, 'login-error'))
    check('gate: Ask is disabled without access',
      window.document.getElementById('ask').disabled === true)

    // A refused sign-in must not pretend to have worked.
    window.document.getElementById('login-code').value = '12345678'
    window.document.getElementById('login-pass').value = 'wrong'
    window.document.getElementById('login-go').click()
    await new Promise((r) => setTimeout(r, 80))
    check('gate: a refused sign-in leaves the card up',
      !window.document.getElementById('view-login').classList.contains('hidden'))
  }

  // ---------- 10. a revoked install ----------
  {
    const { window } = await boot({
      tauri: true,
      access: {
        ...ALLOWED,
        signed_in: false,
        allowed: false,
        message: 'Access revoked. This install no longer has permission.',
        remaining_tokens: 0,
        remaining_requests: 0
      },
      invokeImpl: async () => null
    })

    check('revoked: the message says revoked',
      /revoked/i.test(text(window, 'login-error')), text(window, 'login-error'))
    check('revoked: the answer pane stays hidden',
      window.document.getElementById('view-answer').classList.contains('hidden'))
    check('revoked: Ask is disabled',
      window.document.getElementById('ask').disabled === true)
  }

  // ---------- 11. signed in but out of budget ----------
  {
    const { window } = await boot({
      tauri: true,
      access: {
        ...ALLOWED,
        allowed: false,
        message: "Today's limit is used up. It resets at midnight UTC.",
        remaining_tokens: 0,
        remaining_requests: 0
      },
      invokeImpl: async () => null
    })

    check('exhausted: the card explains the limit',
      /limit is used up/i.test(text(window, 'login-error')), text(window, 'login-error'))
    check('exhausted: the quota line shows what was used',
      /20,000/.test(text(window, 'login-quota')), text(window, 'login-quota'))
    check('exhausted: Ask is disabled until the reset',
      window.document.getElementById('ask').disabled === true)
  }

  // ---------- 12. a granted install ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'Windows: compositor drops this panel.' }
        return null
      }
    })

    check('granted: the answer view is shown',
      !window.document.getElementById('view-answer').classList.contains('hidden'))
    check('granted: the sign-in card is hidden',
      window.document.getElementById('view-login').classList.contains('hidden'))
    check('granted: Ask is usable',
      window.document.getElementById('ask').disabled === false)
    check('granted: the remaining budget is on screen',
      /18,800/.test(text(window, 'state')), text(window, 'state'))
  }

  // ---------- 13. the code field only accepts digits ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async () => null
    })

    const code = window.document.getElementById('login-code')
    code.value = '12ab34cd5678901'
    code.dispatchEvent(new window.Event('input'))
    check('login: letters are stripped from the code',
      code.value === '12345678', code.value)
    check('login: the code is capped at eight digits',
      code.value.length === 8, code.value)
  }

  console.log(failures === 0 ? '\nALL CHECKS PASSED' : `\n${failures} CHECK(S) FAILED`)
  process.exit(failures === 0 ? 0 : 1)
})().catch((e) => {
  console.error('HARNESS ERROR', e)
  process.exit(1)
})

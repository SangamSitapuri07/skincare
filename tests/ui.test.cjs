/**
 * Behaviour tests for the panel, run against the built bundle in a simulated
 * DOM with a fake Tauri backend. No browser, no Rust toolchain, no API key.
 *
 * The properties that matter for this app:
 *   1. a browser preview never claims to have captured or protected anything
 *   2. the answer pipeline renders only what the backend reports, as plain text
 *   3. an error from the backend is shown, and the spinner always clears
 *   4. model output is never injected as HTML
 *   5. settings never receive an API key back from the backend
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

const PROVIDERS = [
  { id: 'groq', label: 'Groq', defaultModel: 'qwen/qwen3.8-27b', envKey: 'GROQ_API_KEY', envHasKey: false },
  { id: 'gemini', label: 'Google Gemini', defaultModel: 'gemini-3.5-flash-lite', envKey: 'GEMINI_API_KEY', envHasKey: false },
  { id: 'openai', label: 'OpenAI', defaultModel: 'gpt-4.1-mini', envKey: 'OPENAI_API_KEY', envHasKey: false },
  { id: 'anthropic', label: 'Anthropic', defaultModel: 'claude-sonnet-5-5', envKey: 'ANTHROPIC_API_KEY', envHasKey: false }
]

const settingsFixture = (overrides = {}) => ({
  provider: 'openai',
  providerLabel: 'OpenAI',
  model: 'gpt-4.1-mini',
  baseUrl: '',
  systemPrompt: '',
  key: { configured: true, hint: 'abcd', source: 'settings', envVariable: '', envFile: '' },
  providers: PROVIDERS,
  envOverrides: [],
  envValues: { model: '', baseUrl: '', prompt: '' },
  envSearchPaths: ['/home/u/.config/app.ghostpanel.desktop/.env', '/app/contents/.env'],
  defaultModel: 'gpt-4.1-mini',
  settingsPath: '/home/u/.config/app.ghostpanel.desktop/settings.json',
  ...overrides
})

async function boot({ tauri, invokeImpl }) {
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
        if (cmd === 'get_settings') return settingsFixture()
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

    emit('ghost://assist', {
      stage: 'thinking', text: '', error: '', provider: '', model: '',
      source: 'Display 1', width: 1568, height: 882, bytes: 245000, latencyMs: 0
    })
    await new Promise((r) => setTimeout(r, 60))
    check('tauri: thinking stage is announced',
      /thinking/i.test(text(window, 'state')), text(window, 'state'))

    emit('ghost://assist', {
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
        if (cmd === 'get_settings') return settingsFixture()
        return null
      }
    })
    emit('ghost://assist', {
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
        if (cmd === 'get_settings') return settingsFixture({ key: { configured: false, hint: '' } })
        return null
      }
    })

    window.document.getElementById('ask').click()
    await new Promise((r) => setTimeout(r, 60))
    emit('ghost://assist', {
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

  // ---------- 5. settings ----------
  {
    const { window, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'get_settings') return settingsFixture()
        if (cmd === 'save_settings') return settingsFixture({ model: 'gpt-5.4-mini' })
        return null
      }
    })

    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 80))
    check('settings: provider is pre-filled', window.document.getElementById('provider').value === 'openai')
    check('settings: the model field shows the stored model',
      window.document.getElementById('model').value === 'gpt-4.1-mini')
    check('settings: only a hint of the key is shown',
      /abcd/.test(text(window, 'key-hint')), text(window, 'key-hint'))
    check('settings: the key input starts empty',
      window.document.getElementById('api-key').value === '')
    check('settings: the file location is shown for auditability',
      text(window, 'settings-path').includes('settings.json'))

    // Saving without typing a key must not send one.
    window.document.getElementById('save-settings').click()
    await new Promise((r) => setTimeout(r, 100))
    const save = calls.find((c) => c.cmd === 'save_settings')
    check('settings: an untouched key field sends no key',
      save !== undefined && save.args.patch.apiKey === undefined, JSON.stringify(save?.args))

    // Typing one does.
    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 50))
    window.document.getElementById('api-key').value = '  sk-new-key-9999  '
    window.document.getElementById('save-settings').click()
    await new Promise((r) => setTimeout(r, 100))
    const save2 = [...calls].reverse().find((c) => c.cmd === 'save_settings')
    check('settings: a typed key is trimmed and sent',
      save2.args.patch.apiKey === 'sk-new-key-9999', JSON.stringify(save2?.args))

    // Clear key uses the explicit flag.
    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 50))
    window.document.getElementById('clear-key').click()
    window.document.getElementById('save-settings').click()
    await new Promise((r) => setTimeout(r, 100))
    const save3 = [...calls].reverse().find((c) => c.cmd === 'save_settings')
    check('settings: clearing uses clearKey rather than an empty key',
      save3.args.patch.clearKey === true && save3.args.patch.apiKey === undefined,
      JSON.stringify(save3?.args))
  }

  // ---------- 6. the new hotkey surface ----------
  {
    const { window, emit, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'get_settings') return settingsFixture()
        if (cmd === 'capture_and_ask' || cmd === 'ask_last_shot') return null
        // Two frames are staged, so Send is a legitimate click here.
        if (cmd === 'staged_count') return { count: 2, max: 3 }
        return null
      }
    })

    const doc = window.document

    // Alt+H: the shortcut overlay, with the keys the user asked for.
    emit('ghost://shortcuts', undefined)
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

    emit('ghost://shortcuts', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('shortcuts: Alt+H again closes it',
      doc.getElementById('view-shortcuts').classList.contains('hidden'))

    // Alt+Z: dim mode.
    emit('ghost://dim', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('dim: Alt+Z dims the panel', doc.getElementById('panel').classList.contains('dim'))
    emit('ghost://dim', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('dim: Alt+Z again restores it', !doc.getElementById('panel').classList.contains('dim'))

    // Ctrl+Shift+T: typing on/off.
    emit('ghost://typing', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('typing: Ctrl+Shift+T pauses the input', doc.getElementById('question').disabled === true)
    check('typing: the pause is announced', /paused/i.test(text(window, 'state')), text(window, 'state'))
    emit('ghost://typing', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('typing: Ctrl+Shift+T resumes it', doc.getElementById('question').disabled === false)

    // Ctrl+Shift+R: reset.
    doc.getElementById('question').value = 'half-typed question'
    emit('ghost://reset-typing', undefined)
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
        if (cmd === 'get_settings')
          return settingsFixture({
            captureHotkey: 'CommandOrControl+Alt+1',
            askHotkey: 'CommandOrControl+Alt+2',
            captureTarget: 'window',
            quickQuestion: 'translate this'
          })
        return null
      }
    })

    check('settings: the configured capture hotkey is shown, not a default',
      window.document.getElementById('capture-hotkey').value === 'CommandOrControl+Alt+1',
      window.document.getElementById('capture-hotkey').value)
    check('settings: the configured ask hotkey is shown',
      window.document.getElementById('ask-hotkey').value === 'CommandOrControl+Alt+2')
    check('settings: the capture target is restored',
      window.document.getElementById('target').value === 'window')

    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 60))
    check('settings: opening settings shows the settings view',
      !window.document.getElementById('view-settings').classList.contains('hidden'))

    emit('ghost://focus-question', undefined)
    await new Promise((r) => setTimeout(r, 60))
    check('ask hotkey: panel returns to the answer view',
      !window.document.getElementById('view-answer').classList.contains('hidden'))
    check('ask hotkey: the question box has focus',
      window.document.activeElement?.id === 'question', window.document.activeElement?.id)
  }


  // ---------- 9. .env keys ----------
  {
    // A key that arrives from .env: the UI must show where it came from and
    // must never render the key itself.
    const { window, calls } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'get_settings')
          return settingsFixture({
            provider: 'groq',
            providerLabel: 'Groq',
            model: 'qwen/qwen3.8-27b',
            defaultModel: 'qwen/qwen3.8-27b',
            key: {
              configured: true,
              hint: 'gsk\u2026abcd',
              source: 'env',
              envVariable: 'GROQ_API_KEY',
              envFile: '/home/u/.config/app.ghostpanel.desktop/.env'
            },
            providers: PROVIDERS.map((p) => (p.id === 'groq' ? { ...p, envHasKey: true } : p))
          })
        if (cmd === 'reload_env')
          return settingsFixture({
            provider: 'groq',
            providerLabel: 'Groq',
            key: {
              configured: true, hint: 'gsk\u2026wxyz', source: 'env',
              envVariable: 'GROQ_API_KEY', envFile: '/app/contents/.env'
            },
            providers: PROVIDERS.map((p) => (p.id === 'groq' ? { ...p, envHasKey: true } : p))
          })
        return null
      }
    })

    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 80))

    const doc = window.document
    check('env: provider list comes from the backend',
      doc.getElementById('provider').options.length === 4,
      `${doc.getElementById('provider').options.length} options`)
    check('env: groq is first in the list',
      doc.getElementById('provider').options[0].value === 'groq',
      doc.getElementById('provider').options[0]?.value)
    check('env: the .env-backed provider is marked',
      /\.env/.test(doc.getElementById('provider').options[0].textContent),
      doc.getElementById('provider').options[0].textContent)

    const hint = doc.getElementById('key-hint').textContent
    check('env: the key source is stated', /GROQ_API_KEY/.test(hint), hint)
    check('env: the file it came from is stated', /\/home\/u\/.+\.env/.test(hint), hint)
    check('env: the key value is never rendered', !/gsk_|gsk[A-Za-z0-9]{10}/.test(hint), hint)
    check('env: a found key is not flagged as missing',
      doc.getElementById('key-hint').dataset.warn === 'false')

    const where = doc.getElementById('env-path').textContent
    check('env: the primary .env path is shown', /\/home\/u\/.+\/\.env/.test(where), where)
    check('env: the primary path is the one shown', /\/home\/u\//.test(doc.getElementById('env-path').textContent),
      doc.getElementById('env-path').textContent)

    // Reload .env must re-invoke the backend and repaint, not just toast.
    doc.getElementById('reload-env').click()
    await new Promise((r) => setTimeout(r, 80))
    check('env: reload asks the backend', calls.some((c) => c.cmd === 'reload_env'))
    check('env: reload repaints the hint',
      /contents\/\.env/.test(doc.getElementById('key-hint').textContent),
      doc.getElementById('key-hint').textContent)
    check('env: reload reports success', !doc.getElementById('toast').classList.contains('hidden'))
  }

  // ---------- 9b. values from .env are shown as overriding, not hidden ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: false, error: null, support: 'ok' }
        if (cmd === 'get_settings')
          return settingsFixture({
            provider: 'groq',
            providerLabel: 'Groq',
            model: '',
            systemPrompt: '',
            key: {
              configured: true, hint: 'gsk\u2026abcd', source: 'env',
              envVariable: 'GROQ_API_KEY', envFile: '/app/.env'
            },
            envOverrides: ['provider', 'model', 'systemPrompt', 'apiKey'],
            envValues: {
              model: 'qwen/qwen3.8-27b',
              baseUrl: '',
              prompt: 'answer in Hindi'
            }
          })
        return null
      }
    })

    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 80))
    const doc = window.document
    check('override: the model field says .env wins',
      /\.env/.test(doc.getElementById('model').placeholder) &&
        /qwen\/qwen3\.8-27b/.test(doc.getElementById('model').placeholder),
      doc.getElementById('model').placeholder)
    check('override: the prompt field says .env wins',
      /answer in Hindi/.test(doc.getElementById('system-prompt').placeholder),
      doc.getElementById('system-prompt').placeholder)
    check('override: the list of overridden fields is shown',
      /model/.test(doc.getElementById('env-hint').textContent) &&
        /apiKey/.test(doc.getElementById('env-hint').textContent),
      doc.getElementById('env-hint').textContent)
    check('override: the stored value is still what the form holds',
      doc.getElementById('model').value === '',
      doc.getElementById('model').value)
  }

  // ---------- 10. no key anywhere ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: false, error: null, support: 'ok' }
        if (cmd === 'get_settings')
          return settingsFixture({
            provider: 'groq',
            providerLabel: 'Groq',
            key: { configured: false, hint: '', source: 'missing', envVariable: '', envFile: '' },
            providers: PROVIDERS
          })
        return null
      }
    })

    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 80))
    const doc = window.document
    const hint = doc.getElementById('key-hint').textContent
    check('no key: says which variable to set', /GROQ_API_KEY=/.test(hint), hint)
    check('no key: says which file to put it in', /\.env/.test(hint), hint)
    check('no key: is flagged as a warning', doc.getElementById('key-hint').dataset.warn === 'true')
  }

  // ---------- 11. old settings payloads still render ----------
  {
    // A backend that predates the env feature returns no providers/envSearchPaths;
    // the panel must degrade instead of throwing.
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: false, error: null, support: 'ok' }
        if (cmd === 'get_settings')
          return {
            provider: 'openai', providerLabel: 'OpenAI', model: 'gpt-4.1-mini',
            baseUrl: '', systemPrompt: '', key: { configured: true, hint: 'abcd' },
            defaultModel: 'gpt-4.1-mini', settingsPath: '/tmp/settings.json'
          }
        return null
      }
    })

    window.document.getElementById('settings-button').click()
    await new Promise((r) => setTimeout(r, 80))
    check('compat: a payload without providers still renders',
      window.document.getElementById('model').value === 'gpt-4.1-mini',
      window.document.getElementById('model').value)
  }

  // ---------- 12. the panel is near-white and colourless ----------
  {
    const { window } = await boot({
      tauri: true,
      invokeImpl: async (cmd) => {
        if (cmd === 'protection_status') return { enabled: true, error: null, support: 'ok' }
        if (cmd === 'get_settings') return settingsFixture()
        return null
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
        if (cmd === 'get_settings') return settingsFixture()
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
    emit('ghost://assist', {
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
        if (cmd === 'get_settings') return settingsFixture()
        if (cmd === 'staged_count') return { count: 0, max: 3 }
        if (cmd === 'arm_typer') { armCount++; return 42 }
        return null
      }
    })
    const doc = window.document

    // An answer arrives, so there is something to type.
    emit('ghost://assist', {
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
    check('typer: the Type button says it will fire now',
      /Type now/i.test(doc.getElementById('type').textContent),
      doc.getElementById('type').textContent)

    // A second press fires; the marker clears.
    doc.getElementById('type').click()
    await new Promise((r) => setTimeout(r, 60))
    check('typer: a second press fires rather than re-arming', armCount === 2)
    check('typer: the armed marker clears after firing',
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
        if (cmd === 'get_settings') return settingsFixture()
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

  console.log(failures === 0 ? '\nALL CHECKS PASSED' : `\n${failures} CHECK(S) FAILED`)
  process.exit(failures === 0 ? 0 : 1)
})().catch((e) => {
  console.error('HARNESS ERROR', e)
  process.exit(1)
})
